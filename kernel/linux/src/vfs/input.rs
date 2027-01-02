//! Volatile input character nodes and the matching read-only sysfs view.
extern crate alloc;

use super::*;
use crate::input::{Bitmap, Metadata};
use alloc::{string::String, vec::Vec};
use core::fmt::{self, Write};

const ENOMEM: i32 = 12;
const INPUT_MAJOR: u32 = 13;
const EVENT_MINOR: u32 = 64;
const MINOR_LIMIT: u32 = 1 << 20;
const DEVICE_MODE: u32 = S_IFCHR | 0o600;

const CAPABILITIES: [(&[u8], &str, Bitmap); 9] = [
    (b"ev", "EV", Bitmap::Events),
    (b"key", "KEY", Bitmap::Codes(1)),
    (b"rel", "REL", Bitmap::Codes(2)),
    (b"abs", "ABS", Bitmap::Codes(3)),
    (b"msc", "MSC", Bitmap::Codes(4)),
    (b"sw", "SW", Bitmap::Codes(5)),
    (b"led", "LED", Bitmap::Codes(0x11)),
    (b"snd", "SND", Bitmap::Codes(0x12)),
    (b"ff", "FF", Bitmap::Codes(0x15)),
];

pub(super) struct State {
    namespace: Option<Namespace>,
    devices: Vec<PublishedInput>,
}

impl State {
    pub(super) const fn new() -> Self {
        Self {
            namespace: None,
            devices: Vec::new(),
        }
    }

    // Last close removes these directories without a separate unmount step.
    pub(super) fn dynamic_sysfs(&self, node: Node) -> bool {
        self.devices
            .iter()
            .any(|device| device.sysfs.entries.iter().any(|entry| entry.node == node))
    }

    pub(super) fn protects(&self, node: Node) -> bool {
        self.namespace
            .is_some_and(|ns| node == ns.directory || node == ns.uinput)
            || self
                .devices
                .iter()
                .any(|device| device.endpoint.node == node)
    }
}

#[derive(Clone, Copy)]
struct Namespace {
    dev: Node,
    directory: Node,
    uinput: Node,
}

struct PublishedInput {
    index: usize,
    input_number: usize,
    endpoint: OwnedEntry,
    sysfs: SysfsEntries,
}

#[derive(Clone, Copy)]
struct OwnedEntry {
    slot: usize,
    node: Node,
}

#[derive(Default)]
struct SysfsEntries {
    root: Option<Node>,
    entries: Vec<OwnedEntry>,
}

struct SysfsDirs {
    root: Node,
    devices: Node,
    class: Node,
    char_devices: Node,
}

#[derive(Default)]
struct Text(String);

impl Write for Text {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        self.0.try_reserve(text.len()).map_err(|_| fmt::Error)?;
        self.0.push_str(text);
        Ok(())
    }
}

fn text(args: fmt::Arguments<'_>) -> Result<String> {
    let mut output = Text::default();
    output.write_fmt(args).map_err(|_| ENOMEM)?;
    Ok(output.0)
}

fn device(major: u32, minor: u32) -> Stat {
    Stat {
        mode: DEVICE_MODE,
        major,
        minor,
        ..Stat::default()
    }
}

fn directory() -> Stat {
    Stat {
        mode: S_IFDIR | 0o555,
        ..Stat::default()
    }
}

fn minor(index: usize) -> Result<u32> {
    u32::try_from(index)
        .ok()
        .and_then(|index| EVENT_MINOR.checked_add(index))
        .filter(|&minor| minor < MINOR_LIMIT)
        .ok_or(EINVAL)
}

impl Vfs<'_> {
    /// Install the uinput control inode and the directory for its live events.
    /// These additions are volatile even when /dev is backed by ext4.
    pub fn register_uinput(&mut self) -> Result<Node> {
        if let Some(namespace) = self.input.namespace {
            self.validate_input_namespace(namespace)?;
            return Ok(namespace.uinput);
        }
        let dev = self.child(ROOT, b"dev").ok_or(ENOENT)?;
        self.dir(dev)?;
        if self.tmpfs_covering(dev).is_some() {
            return Err(EBUSY);
        }
        if self.child(dev, b"uinput").is_some() {
            return Err(EEXIST);
        }
        let (directory, new_directory) = match self.child(dev, b"input") {
            Some(directory) => {
                self.dir(directory)?;
                if self.tmpfs_covering(directory).is_some() {
                    return Err(EBUSY);
                }
                (directory, None)
            }
            None => {
                let directory = self.add_input_dev_entry(
                    dev,
                    b"input",
                    Stat {
                        mode: S_IFDIR | 0o755,
                        ..Stat::default()
                    },
                    &[],
                )?;
                let entry = self.owned_input_entry(dev, b"input", directory);
                (directory, Some(entry))
            }
        };
        let uinput = match self.add_input_dev_entry(dev, b"uinput", device(10, 223), &[]) {
            Ok(node) => node,
            Err(error) => {
                if let Some(entry) = new_directory {
                    self.remove_owned_input(entry, false);
                }
                return Err(error);
            }
        };
        self.input.namespace = Some(Namespace {
            dev,
            directory,
            uinput,
        });
        Ok(uinput)
    }

    fn add_input_dev_entry(
        &mut self,
        parent: Node,
        name: &[u8],
        metadata: Stat,
        data: &[u8],
    ) -> Result<Node> {
        if self.on_ext4(parent) {
            return self.add_volatile_entry(parent, name, metadata, data);
        }
        self.add(parent, Name::new(name)?, metadata, data)
    }

    fn validate_input_namespace(&self, namespace: Namespace) -> Result<()> {
        if self.child(ROOT, b"dev") != Some(namespace.dev)
            || self.child(namespace.dev, b"input") != Some(namespace.directory)
            || self.child(namespace.dev, b"uinput") != Some(namespace.uinput)
            || self.tmpfs_covering(namespace.dev).is_some()
            || self.tmpfs_covering(namespace.directory).is_some()
        {
            return Err(EBUSY);
        }
        Ok(())
    }

    /// Publish metadata before the event node becomes discoverable. The
    /// dispatcher holds exclusive VFS access throughout this operation.
    pub fn publish_input(&mut self, index: usize, meta: &Metadata) -> Result<Node> {
        let minor = minor(index)?;
        let namespace = self.input.namespace.ok_or(ENXIO)?;
        self.validate_input_namespace(namespace)?;
        let event_name = text(format_args!("event{index}"))?;
        if self
            .child(namespace.directory, event_name.as_bytes())
            .is_some()
            || self
                .input
                .devices
                .iter()
                .any(|device| device.index == index || device.input_number == meta.input_number)
        {
            return Err(EEXIST);
        }
        self.input.devices.try_reserve(1).map_err(|_| ENOMEM)?;
        let mut sysfs = SysfsEntries::default();
        let result = (|| {
            if let Some(dirs) = self.input_sysfs_dirs()? {
                sysfs.root = Some(dirs.root);
                self.publish_input_sysfs(&mut sysfs, &dirs, index, minor, meta)?;
            }
            self.add_input_dev_entry(
                namespace.directory,
                event_name.as_bytes(),
                device(INPUT_MAJOR, minor),
                &[],
            )
        })();
        match result {
            Ok(node) => {
                let endpoint =
                    self.owned_input_entry(namespace.directory, event_name.as_bytes(), node);
                self.input.devices.push(PublishedInput {
                    index,
                    input_number: meta.input_number,
                    endpoint,
                    sysfs,
                });
                Ok(node)
            }
            Err(error) => {
                self.remove_input_sysfs(sysfs);
                Err(error)
            }
        }
    }

    /// Drop the published name. VFS references held by existing descriptions
    /// keep the old inode generation alive until the last close.
    pub fn unpublish_input(&mut self, index: usize, meta: &Metadata, node: Node) -> Result<()> {
        let slot = self
            .input
            .devices
            .iter()
            .position(|device| {
                device.index == index
                    && device.input_number == meta.input_number
                    && device.endpoint.node == node
            })
            .ok_or(ENOENT)?;
        let device = &self.input.devices[slot];
        if let Some(root) = device.sysfs.root
            && self.tmpfs_for(root).is_some_and(|mount| mount.root == root)
            && device
                .sysfs
                .entries
                .iter()
                .any(|entry| self.tmpfs_covering(entry.node).is_some())
        {
            return Err(EBUSY);
        }
        let device = self.input.devices.swap_remove(slot);
        self.remove_owned_input(device.endpoint, true);
        self.remove_input_sysfs(device.sysfs);
        Ok(())
    }

    fn owned_input_entry(&self, parent: Node, name: &[u8], node: Node) -> OwnedEntry {
        let slot = self
            .entry_index(parent, name)
            .expect("published input name");
        debug_assert!(self.entry(slot).is_some_and(|entry| entry.node == node));
        OwnedEntry { slot, node }
    }

    fn remove_input_sysfs(&mut self, sysfs: SysfsEntries) {
        if let Some(root) = sysfs.root
            && self.tmpfs_for(root).is_some_and(|mount| mount.root == root)
        {
            for entry in sysfs.entries.into_iter().rev() {
                self.remove_owned_input(entry, false);
            }
        }
    }

    fn remove_owned_input(&mut self, owned: OwnedEntry, notify: bool) {
        let Some(entry) = self
            .entry(owned.slot)
            .copied()
            .filter(|entry| entry.node == owned.node)
        else {
            return;
        };
        let dir = self.inodes[usize::from(entry.node.index)].kind() == S_IFDIR;
        let parent = usize::from(entry.parent.index);
        let covered = self.inodes[parent];
        if notify {
            self.notify_name(entry.parent, inotify::DELETE, 0, entry.name, dir);
            if !dir {
                self.notifications[0].emit(entry.node, inotify::ATTRIB, 0, Name::EMPTY, false);
            }
        }
        self.remove_entry(owned.slot, entry, dir);
        if covered.backing.is_some() {
            // The volatile directory entry was never part of ext4.
            self.inodes[parent].metadata = covered.metadata;
            self.inodes[parent].backing = covered.backing;
        }
    }

    pub(super) fn populate_input_sysfs_dirs(&mut self, root: Node) -> Result<()> {
        #[cfg(not(feature = "large-root"))]
        for path in [b"class".as_slice(), b"dev"] {
            self.mkdir(root, path, 0o555, 0)?;
        }
        for path in [
            b"class/input".as_slice(),
            b"dev/char",
            b"devices/virtual",
            b"devices/virtual/input",
        ] {
            self.mkdir(root, path, 0o555, 0)?;
        }
        Ok(())
    }

    fn input_sysfs_dirs(&self) -> Result<Option<SysfsDirs>> {
        let Some(covered) = self.child(ROOT, b"sys") else {
            return Ok(None);
        };
        let Some(mount) = self.tmpfs_covering(covered) else {
            return Ok(None);
        };
        if mount.kind != tmpfs::Kind::Sysfs || !mount.readonly() {
            return Ok(None);
        }
        let root = mount.root;
        let directory = |path: &[u8]| -> Result<Node> {
            let node = self.chdir(root, path)?;
            self.validate_input_sysfs_parent(root, node)?;
            Ok(node)
        };
        Ok(Some(SysfsDirs {
            root,
            devices: directory(b"devices/virtual/input")?,
            class: directory(b"class/input")?,
            char_devices: directory(b"dev/char")?,
        }))
    }

    fn validate_input_sysfs_parent(&self, root: Node, parent: Node) -> Result<()> {
        self.dir(parent)?;
        if !self.tmpfs_for(parent).is_some_and(|mount| {
            mount.root == root && mount.kind == tmpfs::Kind::Sysfs && mount.readonly()
        }) {
            return Err(EBUSY);
        }
        Ok(())
    }

    /// Add only a generated entry to the validated sealed sysfs mount.
    /// The ordinary add, link, write and remove paths remain read-only.
    fn add_input_sysfs(
        &mut self,
        sysfs: &mut SysfsEntries,
        parent: Node,
        name: &[u8],
        metadata: Stat,
        data: &[u8],
    ) -> Result<Node> {
        self.validate_input_sysfs_parent(sysfs.root.ok_or(EINVAL)?, parent)?;
        let name = Name::new(name)?;
        sysfs.entries.try_reserve(1).map_err(|_| ENOMEM)?;
        let slot = self.reserve_entry_slot(parent, &name)?;
        let node = self.create_inode(parent, Some((slot, name)), metadata, data)?;
        sysfs.entries.push(OwnedEntry { slot, node });
        Ok(node)
    }

    fn publish_input_sysfs(
        &mut self,
        sysfs: &mut SysfsEntries,
        dirs: &SysfsDirs,
        index: usize,
        minor: u32,
        meta: &Metadata,
    ) -> Result<()> {
        let input_name = text(format_args!("input{}", meta.input_number))?;
        let event_name = text(format_args!("event{index}"))?;
        let char_device = text(format_args!("{INPUT_MAJOR}:{minor}"))?;
        let input =
            self.add_input_sysfs(sysfs, dirs.devices, input_name.as_bytes(), directory(), &[])?;
        let event = self.add_input_sysfs(sysfs, input, event_name.as_bytes(), directory(), &[])?;
        let id = self.add_input_sysfs(sysfs, input, b"id", directory(), &[])?;
        let caps = self.add_input_sysfs(sysfs, input, b"capabilities", directory(), &[])?;
        let mut attr = |parent, name: &[u8], value: &[u8]| {
            self.add_input_sysfs(
                sysfs,
                parent,
                name,
                Stat {
                    mode: S_IFREG | 0o444,
                    ..Stat::default()
                },
                value,
            )
            .map(|_| ())
        };
        let mut name = [0; 81];
        let len = meta.name().len();
        if len >= name.len() {
            return Err(EINVAL);
        }
        name[..len].copy_from_slice(meta.name());
        name[len] = b'\n';
        attr(input, b"name", &name[..=len])?;
        attr(input, b"phys", b"\n")?;
        attr(input, b"uniq", b"\n")?;

        let [bus, vendor, product, version] = meta.id;
        for (name, value) in [
            (b"bustype".as_slice(), bus),
            (b"vendor", vendor),
            (b"product", product),
            (b"version", version),
        ] {
            attr(id, name, text(format_args!("{value:04x}\n"))?.as_bytes())?;
        }
        let mut info = Text::default();
        writeln!(info, "PRODUCT={bus:x}/{vendor:x}/{product:x}/{version:x}").map_err(|_| ENOMEM)?;
        if let Ok(name) = core::str::from_utf8(meta.name())
            && !name
                .bytes()
                .any(|byte| byte.is_ascii_control() || byte == b'"')
        {
            writeln!(info, "NAME=\"{name}\"").map_err(|_| ENOMEM)?;
        }

        let mut bits = Text::default();
        meta.write_bitmap(Bitmap::Properties, &mut bits)
            .map_err(|_| ENOMEM)?;
        attr(input, b"properties", bits.0.as_bytes())?;
        writeln!(info, "PROP={}", bits.0.trim_end()).map_err(|_| ENOMEM)?;
        for (name, key, kind) in CAPABILITIES {
            bits.0.clear();
            meta.write_bitmap(kind, &mut bits).map_err(|_| ENOMEM)?;
            attr(caps, name, bits.0.as_bytes())?;
            if key == "EV" || bits.0 != "0\n" {
                writeln!(info, "{key}={}", bits.0.trim_end()).map_err(|_| ENOMEM)?;
            }
        }
        attr(input, b"uevent", info.0.as_bytes())?;
        attr(
            event,
            b"dev",
            text(format_args!("{char_device}\n"))?.as_bytes(),
        )?;
        attr(
            event,
            b"uevent",
            text(format_args!(
                "MAJOR={INPUT_MAJOR}\nMINOR={minor}\nDEVNAME=input/{event_name}\n"
            ))?
            .as_bytes(),
        )?;

        let input_path = text(format_args!("../../devices/virtual/input/{input_name}"))?;
        let event_path = text(format_args!("{input_path}/{event_name}"))?;
        for (parent, name, target) in [
            (
                input,
                b"subsystem".as_slice(),
                b"../../../../class/input".as_slice(),
            ),
            (event, b"subsystem", b"../../../../../class/input"),
            (event, b"device", b".."),
            (dirs.class, input_name.as_bytes(), input_path.as_bytes()),
            (dirs.class, event_name.as_bytes(), event_path.as_bytes()),
            (
                dirs.char_devices,
                char_device.as_bytes(),
                event_path.as_bytes(),
            ),
        ] {
            self.add_input_sysfs(
                sysfs,
                parent,
                name,
                Stat {
                    mode: S_IFLNK | 0o777,
                    ..Stat::default()
                },
                target,
            )?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
