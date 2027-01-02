//! Linux ELF startup. Stage arguments before changing any mapping.
//! A failed exec returns with the old image intact. Building the candidate
//! never activates it, exposes an RX alias, or edits the caller's descriptors.

#[cfg(all(keruba_runtime, feature = "server-root"))]
use crate::memory::TextMapping;
use crate::memory::{Memory, Perm, Registers, Space};
use keruba_linux::{
    elf,
    layout::PAGE,
    vfs::{DirectoryEntry, Node, ROOT, Result, Vfs},
};

pub const TRAMPOLINE: usize = 0x3fff_f000;
pub(crate) use crate::exec_stack::{STACK_SIZE, STACK_TOP};
const _: () = assert!(PAGE == crate::exec_stack::PAGE && STRINGS + 8192 == crate::exec_stack::TAIL);
const STRINGS: usize = 32768;
const NARGS: usize = 256;
const AUX_PAIRS: usize = 16;
// The variable part is AT_RANDOM. The last pair is always AT_NULL.
const AUX_BYTES: usize = (AUX_PAIRS + 2) * 16;

/// The original ELF64 vector for procfs. Store pointers as words, never
/// dereference them or include the random bytes and strings they point to.
#[derive(Clone, Copy)]
pub(crate) struct Auxv {
    data: [u8; AUX_BYTES],
    len: usize,
}
impl Auxv {
    pub const EMPTY: Self = Self {
        data: [0; AUX_BYTES],
        len: 0,
    };
    pub fn bytes(&self) -> &[u8] {
        &self.data[..self.len]
    }
}

const E2BIG: i32 = 7;
const ENOEXEC: i32 = 8;
const EFAULT: i32 = 14;
const ELIBBAD: i32 = 80;

/// All strings (including the executable name) are stored once, terminated,
/// with offsets independent of the outgoing address space.
pub struct Arguments {
    data: [u8; STRINGS],
    used: usize,
    offsets: [usize; NARGS],
    count: usize,
    argc: usize,
}
impl Arguments {
    pub fn new() -> Self {
        Self {
            data: [0; STRINGS],
            used: 0,
            offsets: [0; NARGS],
            count: 0,
            argc: 0,
        }
    }
    pub fn push(&mut self, s: &[u8]) -> Result<()> {
        if s.len() >= STRINGS - self.used || self.count == NARGS {
            return Err(E2BIG);
        }
        self.offsets[self.count] = self.used;
        self.count += 1;
        self.data[self.used..self.used + s.len()].copy_from_slice(s);
        self.used += s.len() + 1;
        Ok(())
    }
    pub fn finish_args(&mut self) {
        self.argc = self.count
    }
    fn vector(&mut self, memory: &Memory, space: &Space, mut ptr: usize) -> Result<()> {
        if ptr == 0 {
            return Ok(());
        }
        loop {
            let mut raw = [0; 8];
            memory.read(space, ptr, &mut raw)?;
            let addr = usize::from_le_bytes(raw);
            if addr == 0 {
                return Ok(());
            }
            if self.count == NARGS || self.used == STRINGS {
                return Err(E2BIG);
            }
            let n = memory
                .string(space, addr, &mut self.data[self.used..])
                .map_err(|e| if e == 36 { E2BIG } else { e })?;
            self.offsets[self.count] = self.used;
            self.count += 1;
            self.used += n + 1;
            ptr = ptr.checked_add(8).ok_or(EFAULT)?;
        }
    }
    pub fn from_user(memory: &Memory, space: &Space, argv: usize, envp: usize) -> Result<Self> {
        let mut args = Self::new();
        args.vector(memory, space, argv)?;
        if args.count == 0 {
            args.push(b"")?
        }
        args.finish_args();
        args.vector(memory, space, envp)?;
        Ok(args)
    }
    fn get(&self, i: usize) -> &[u8] {
        let end = if i + 1 == self.count {
            self.used
        } else {
            self.offsets[i + 1]
        };
        &self.data[self.offsets[i]..end - 1]
    }
    fn script(&self, interp: &[u8], option: &[u8], path: &[u8]) -> Result<Self> {
        let mut args = Self::new();
        args.push(interp)?;
        if !option.is_empty() {
            args.push(option)?
        }
        args.push(path)?;
        for i in 1..self.argc {
            args.push(self.get(i))?
        }
        args.finish_args();
        for i in self.argc..self.count {
            args.push(self.get(i))?
        }
        Ok(args)
    }
    fn stack(
        &self,
        plan: &elf::Plan,
        interp_base: usize,
        filename: &[u8],
        buf: &mut [u8],
        seed: Option<[u8; 16]>,
    ) -> Result<(usize, usize, Auxv)> {
        let name = buf.len().checked_sub(filename.len() + 1).ok_or(E2BIG)?;
        buf[name..name + filename.len()].copy_from_slice(filename);
        let base = STACK_TOP - buf.len();
        let mut end = name;
        if let Some(random) = seed {
            end = name.checked_sub(16).ok_or(E2BIG)?;
            buf[end..name].copy_from_slice(&random);
        }
        let strings = end.checked_sub(self.used).ok_or(E2BIG)?;
        buf[strings..end].copy_from_slice(&self.data[..self.used]);
        // Only the profile with a real entropy source supplies AT_RANDOM.
        // AArch64 FP/ASIMD or x86-64 baseline x87, TSC, CMOV, MMX, FXSR, SSE, SSE2.
        let auxv: [(usize, usize); AUX_PAIRS] = [
            (3, plan.phdr),
            (4, 56),
            (5, plan.phnum),
            (6, PAGE),
            (7, interp_base),
            (8, 0),
            (9, plan.entry),
            (11, 0),
            (12, 0),
            (13, 0),
            (14, 0),
            (16, if cfg!(keruba_x86) { 0x0780_8011 } else { 3 }),
            (17, 100),
            (23, 0),
            (26, 0),
            (31, base + name),
        ];
        let words = self.count + 3 + (auxv.len() + 1 + usize::from(seed.is_some())) * 2;
        let sp = strings.checked_sub(words * 8).ok_or(E2BIG)? & !15;
        let mut at = sp;
        let mut word = |value: usize| {
            buf[at..at + 8].copy_from_slice(&value.to_le_bytes());
            at += 8;
        };
        word(self.argc);
        for off in &self.offsets[..self.argc] {
            word(base + strings + *off)
        }
        word(0);
        for off in &self.offsets[self.argc..self.count] {
            word(base + strings + *off)
        }
        word(0);
        for (tag, value) in auxv {
            word(tag);
            word(value)
        }
        if seed.is_some() {
            word(25);
            word(base + end)
        }
        word(0);
        word(0);
        let start = sp + (self.count + 3) * 8;
        let mut saved = Auxv::EMPTY;
        saved.len = at - start;
        saved.data[..saved.len].copy_from_slice(&buf[start..at]);
        Ok((base + sp, base + strings, saved))
    }
}

pub struct Image {
    pub regs: Registers,
    pub space: Space,
    pub brk: usize,
    pub file: DirectoryEntry,
    pub command: crate::procfs::Command,
}
#[cfg(keruba_dynamic_ram)]
type Executable<'a> = keruba_linux::vfs::FileBytes<'a>;
#[cfg(not(keruba_dynamic_ram))]
type Executable<'a> = &'a [u8];

#[cfg(keruba_dynamic_disk)]
mod stream;

#[cfg(feature = "disk")]
fn prepare(disk: &mut crate::disk::Disk<'_>, fs: &mut Vfs<'_>, node: Node) -> Result<()> {
    #[cfg(keruba_dynamic_disk)]
    if fs.ext4_unloaded(node) && !fs.ext4_fits(node, None) {
        // An unloaded file with shared aliases can have newer bytes in
        // memory. Keep the same ETXTBSY decision as cache_ext4_file.
        #[cfg(keruba_file_alias)]
        if fs.has_shared_pages(node) {
            return Err(26);
        }
        return Ok(());
    }
    disk.cache(fs, node)
}

fn read_prefix(
    fs: &Vfs<'_>,
    #[cfg(keruba_dynamic_disk)] disk: &mut crate::disk::Disk<'_>,
    node: Node,
    out: &mut [u8],
) -> Result<usize> {
    #[cfg(keruba_dynamic_disk)]
    if fs.ext4_unloaded(node) {
        return fs.read_ext4_range(node, disk.media, 0, out);
    }
    fs.read_at(node, 0, out).map_err(|_| 13)
}

enum Input<'a> {
    Resident(Executable<'a>),
    #[cfg(keruba_dynamic_disk)]
    Disk(stream::File<'a>),
}

fn executable<'a>(fs: &'a Vfs<'_>, node: Node) -> Result<Input<'a>> {
    fs.access(node, 1)?;
    #[cfg(keruba_dynamic_disk)]
    if fs.ext4_unloaded(node) {
        return Ok(Input::Disk(stream::File { fs, node }));
    }
    #[cfg(keruba_dynamic_ram)]
    return fs
        .file_bytes(node)
        .map(Input::Resident)
        .map_err(|error| if error == 28 { 12 } else { 13 });
    #[cfg(not(keruba_dynamic_ram))]
    fs.regular(node).map(Input::Resident).map_err(|_| 13)
}

impl Input<'_> {
    fn plan(
        &self,
        fs: &Vfs<'_>,
        #[cfg(keruba_dynamic_disk)] disk: &mut crate::disk::Disk<'_>,
        interpreter: bool,
    ) -> Result<(elf::Plan, Option<Node>)> {
        let data = match self {
            Self::Resident(bytes) => bytes.as_ref(),
            #[cfg(keruba_dynamic_disk)]
            Self::Disk(file) => return file.plan(disk, interpreter),
        };
        if interpreter {
            let plan = elf::parse_interpreter(data).map_err(|_| ELIBBAD)?;
            return Ok((plan, None));
        }
        let plan = elf::parse(data).map_err(|_| ENOEXEC)?;
        let node = plan
            .interpreter(data)
            .map_err(|_| ENOEXEC)?
            .map(|name| fs.lookup(ROOT, name, true))
            .transpose()?;
        Ok((plan, node))
    }
}

fn map_segments(
    mem: &mut Memory,
    space: &mut Space,
    _node: Node,
    plan: &elf::Plan,
    input: &Input<'_>,
    #[cfg(keruba_dynamic_disk)] disk: &mut crate::disk::Disk<'_>,
) -> Result<()> {
    for seg in plan.segments() {
        let perm = if seg.execute {
            Perm::Execute
        } else if seg.write {
            Perm::Write
        } else {
            Perm::Read
        };
        let first = seg.va & !(PAGE - 1);
        let end = (seg.va + seg.memsz).next_multiple_of(PAGE);
        // Linux maps from the file page boundary. The planner checked
        // congruence and both ends.
        let start = seg.offset - (seg.va - first);
        let backed = if seg.filesz == 0 {
            0
        } else {
            seg.offset + seg.filesz - start
        };
        let init = match input {
            Input::Resident(bytes) if backed != 0 => &bytes[start..start + backed],
            Input::Resident(_) => &[][..],
            #[cfg(keruba_dynamic_disk)]
            Input::Disk(file) => {
                file.segment(disk, start, backed, first..end, |range, data| {
                    mem.map(space, range.start, range.end, perm, data)
                })?;
                continue;
            }
        };
        #[cfg(all(keruba_runtime, feature = "server-root"))]
        if perm == Perm::Execute && !init.is_empty() {
            let backed_end = first + init.len().next_multiple_of(PAGE);
            if mem.map_runtime_text(
                space,
                TextMapping {
                    range: first..backed_end,
                    node: _node,
                    offset: start,
                    backed: init.len(),
                    replace: false,
                },
                |_, off, out| {
                    out.copy_from_slice(&init[off..off + out.len()]);
                    Ok(())
                },
            )? {
                if backed_end != end {
                    mem.map(space, backed_end, end, perm, &[])?;
                }
                continue;
            }
        }
        mem.map(space, first, end, perm, init)?;
    }
    Ok(())
}

pub fn load(
    mem: &mut Memory,
    fs: &mut Vfs<'_>,
    #[cfg(feature = "disk")] disk: &mut crate::disk::Disk<'_>,
    cwd: Node,
    path: &[u8],
    args: &Arguments,
    seed: Option<[u8; 16]>,
) -> Result<Image> {
    let (_, entry) = fs.lookup_named(cwd, path, true)?;
    let file = entry.ok_or(13)?;
    load_node(
        mem,
        fs,
        #[cfg(feature = "disk")]
        disk,
        Program {
            file,
            path,
            empty_path: false,
            script_inaccessible: false,
            stack_limit: crate::system::StackLimit::INITIAL,
        },
        cwd,
        args,
        seed,
    )
}

pub struct Program<'a> {
    pub file: DirectoryEntry,
    pub path: &'a [u8],
    // Empty-path exec uses the file's directory entry for comm, while
    // AT_EXECFN and a script's interpreter argument keep /dev/fd/N.
    pub empty_path: bool,
    pub script_inaccessible: bool,
    pub stack_limit: crate::system::StackLimit,
}

pub fn load_node(
    mem: &mut Memory,
    fs: &mut Vfs<'_>,
    #[cfg(feature = "disk")] disk: &mut crate::disk::Disk<'_>,
    program: Program<'_>,
    cwd: Node,
    args: &Arguments,
    seed: Option<[u8; 16]>,
) -> Result<Image> {
    let Program {
        mut file,
        path,
        empty_path,
        script_inaccessible,
        stack_limit,
    } = program;
    #[cfg(feature = "disk")]
    prepare(disk, fs, file.node())?;
    #[cfg(keruba_file_alias)]
    mem.flush_shared(fs, file.node(), 0..usize::MAX);
    fs.access(file.node(), 1)?;
    let mut prefix = [0; 256];
    let read = read_prefix(
        fs,
        #[cfg(keruba_dynamic_disk)]
        disk,
        file.node(),
        &mut prefix,
    )?;
    let rewritten;
    let args = if prefix[..read].starts_with(b"#!") {
        if script_inaccessible {
            return Err(2);
        }
        let line = &prefix[2..read];
        let end = line.iter().position(|b| *b == b'\n').ok_or(ENOEXEC)?;
        let line = line[..end].trim_ascii();
        let k = line
            .iter()
            .position(|b| *b == b' ' || *b == b'\t')
            .unwrap_or(line.len());
        let interp = &line[..k];
        if interp.is_empty() || line.contains(&0) {
            return Err(ENOEXEC);
        }
        rewritten = args.script(interp, line[k..].trim_ascii(), path)?;
        let (_, interpreter) = fs.lookup_named(cwd, interp, true)?;
        file = interpreter.ok_or(13)?;
        #[cfg(feature = "disk")]
        prepare(disk, fs, file.node())?;
        #[cfg(keruba_file_alias)]
        mem.flush_shared(fs, file.node(), 0..usize::MAX);
        &rewritten
    } else {
        args
    };
    let data = executable(fs, file.node())?;
    let (plan, interpreter) = data.plan(
        fs,
        #[cfg(keruba_dynamic_disk)]
        disk,
        false,
    )?;
    let interpreter = if let Some(node) = interpreter {
        #[cfg(feature = "disk")]
        {
            // Pin any resident main ELF while loading its interpreter.
            fs.retain(file.node())?;
            let cached = prepare(disk, fs, node);
            fs.release(file.node())
                .expect("staged executable reference");
            cached?;
        }
        #[cfg(keruba_file_alias)]
        mem.flush_shared(fs, node, 0..usize::MAX);
        let data = executable(fs, node)?;
        let (plan, _) = data.plan(
            fs,
            #[cfg(keruba_dynamic_disk)]
            disk,
            true,
        )?;
        Some((node, plan, data))
    } else {
        None
    };
    #[cfg(feature = "disk")]
    let data = executable(fs, file.node())?;
    let (entry, interp_base) = interpreter
        .as_ref()
        .map_or((plan.entry, 0), |(_, interp, _)| {
            (interp.entry, interp.base)
        });
    let mut tail = [0u8; crate::exec_stack::TAIL];
    let (sp, arg_start, auxv) = args.stack(&plan, interp_base, path, &mut tail, seed)?;
    // Validate the entire staged range before allocating the candidate root.
    let stack = crate::exec_stack::plan(sp, stack_limit.bytes()).ok_or(E2BIG)?;
    let mut space = mem.space()?;
    let populate = (|| {
        map_segments(
            mem,
            &mut space,
            file.node(),
            &plan,
            &data,
            #[cfg(keruba_dynamic_disk)]
            disk,
        )?;
        if let Some((node, interp, data)) = &interpreter {
            map_segments(
                mem,
                &mut space,
                *node,
                interp,
                data,
                #[cfg(keruba_dynamic_disk)]
                disk,
            )?;
        }
        if stack.bottom < stack.copy_at {
            mem.map(&mut space, stack.bottom, stack.copy_at, Perm::Write, &[])?;
        }
        mem.map(
            &mut space,
            stack.copy_at,
            STACK_TOP,
            Perm::Write,
            &tail[stack.skip..],
        )?;
        #[cfg(keruba_x86)]
        let restorer: &[u8] = &[0xb8, 15, 0, 0, 0, 0x0f, 0x05];
        #[cfg(not(keruba_x86))]
        let restorer: &[u8] = &[0x68, 0x11, 0x80, 0xd2, 0x01, 0x00, 0x00, 0xd4];
        mem.map(
            &mut space,
            TRAMPOLINE,
            TRAMPOLINE + PAGE,
            Perm::Execute,
            restorer,
        )?;
        Ok(())
    })();
    if let Err(e) = populate {
        mem.destroy(space);
        return Err(e);
    }
    let mut regs = Registers::default();
    regs.pc = entry;
    regs.sp = sp;
    #[cfg(keruba_x86)]
    {
        regs.pstate = 0x202;
        regs.simd = keruba_linux::signal::x86::initial_fpu(0xffbf);
    }
    Ok(Image {
        regs,
        space,
        brk: plan.brk,
        file,
        command: crate::procfs::Command::new(
            if empty_path { file.bytes() } else { path },
            arg_start,
            &args.data[..if args.argc < args.count {
                args.offsets[args.argc]
            } else {
                args.used
            }],
        )
        .with_auxv(auxv),
    })
}

#[cfg(all(test, not(keruba_x86)))]
#[test]
fn proc_auxv_is_only_the_vector_written_after_envp() {
    let plan = elf::parse(include_bytes!("../../m3-fixture-probe/fixture/fixture")).unwrap();
    let mut args = Arguments::new();
    args.push(b"/bin/demo").unwrap();
    args.push(b"two").unwrap();
    args.finish_args();
    args.push(b"LANG=C").unwrap();
    for seed in [None, Some([0x89; 16])] {
        let mut tail = [0; 4096];
        let (sp, _, auxv) = args.stack(&plan, 0, b"/bin/demo", &mut tail, seed).unwrap();
        // argc, argv[0..2], NULL, envp[0], NULL
        let start = sp - (STACK_TOP - tail.len()) + 6 * 8;
        let data = auxv.bytes();
        assert_eq!(data.len(), (17 + usize::from(seed.is_some())) * 16);
        assert_eq!(data, &tail[start..start + data.len()]);
        assert_eq!(&data[..8], &3u64.to_le_bytes());
        assert_eq!(&data[data.len() - 16..], &[0; 16]);
        if let Some(random) = seed {
            let last = &data[data.len() - 32..];
            assert_eq!(&last[..8], &25u64.to_le_bytes());
            let addr = usize::from_le_bytes(last[8..16].try_into().unwrap());
            let off = addr - (STACK_TOP - tail.len());
            assert_eq!(&tail[off..off + 16], &random);
            assert!(!data.windows(16).any(|s| s == random));
        }
        tail.fill(0);
        assert_eq!(&auxv.bytes()[..8], &3u64.to_le_bytes());
    }
}
