use super::{Error, cell, one_string, require_available, set};

const CPU_NAMES: [&[u8]; 4] = [b"cpu@0", b"cpu@1", b"cpu@2", b"cpu@3"];
const PSCI_COMPATIBLE: &[u8] = b"arm,psci-1.0\0arm,psci-0.2\0arm,psci\0";
const PSCI_CPU_ON: u32 = 0xc4000003;

#[derive(Default)]
enum Section {
    #[default]
    Other,
    Cpus,
    Psci,
}

#[derive(Default)]
struct Cpu<'a> {
    name: &'a [u8],
    device_type: Option<&'a [u8]>,
    compatible: Option<&'a [u8]>,
    status: Option<&'a [u8]>,
    affinity: Option<u32>,
    enable_method: Option<&'a [u8]>,
}

#[derive(Default)]
pub(super) struct Platform<'a> {
    section: Section,
    root_compatible: Option<&'a [u8]>,
    cpus_seen: Option<()>,
    cpus_status: Option<&'a [u8]>,
    cpu_addr_cells: Option<u32>,
    cpu_size_cells: Option<u32>,
    cpu: Option<Cpu<'a>>,
    cpu_mask: u8,
    cpu_psci_mask: u8,
    psci_seen: Option<()>,
    psci_status: Option<&'a [u8]>,
    psci_compatible: Option<&'a [u8]>,
    psci_method: Option<&'a [u8]>,
    psci_cpu_on: Option<u32>,
}

impl<'a> Platform<'a> {
    pub(super) fn begin(&mut self, depth: usize, name: &'a [u8]) -> Result<(), Error> {
        match (depth, &self.section, name) {
            (1, _, b"cpus") => {
                set(&mut self.cpus_seen, ())?;
                self.section = Section::Cpus;
            }
            (1, _, b"psci") => {
                set(&mut self.psci_seen, ())?;
                self.section = Section::Psci;
            }
            (1, _, _) if name.starts_with(b"cpus@") || name.starts_with(b"psci@") => {
                return Err(Error::Unsupported);
            }
            // The launcher pins the machine. The kernel uses MPIDR affinities
            // from the CPU nodes and does not use the advisory CPU map.
            (2, Section::Cpus, b"cpu-map") => {}
            (2, Section::Cpus, _) if name.starts_with(b"cpu@") => {
                self.cpu = Some(Cpu {
                    name,
                    ..Cpu::default()
                });
            }
            (2, Section::Cpus | Section::Psci, _) => return Err(Error::Unsupported),
            (3, Section::Cpus, _) if self.cpu.is_some() => return Err(Error::Unsupported),
            _ => {}
        }
        Ok(())
    }

    pub(super) fn end(&mut self, depth: usize) -> Result<(), Error> {
        if depth == 3
            && let Some(cpu) = self.cpu.take()
        {
            self.add_cpu(cpu)?;
        }
        if depth == 2 {
            self.section = Section::Other;
        }
        Ok(())
    }

    pub(super) fn property(
        &mut self,
        depth: usize,
        name: &[u8],
        value: &'a [u8],
    ) -> Result<(), Error> {
        match (depth, &self.section, name) {
            (1, _, b"compatible") => set(&mut self.root_compatible, one_string(value)?)?,
            (2, Section::Cpus, b"status") => set(&mut self.cpus_status, value)?,
            (2, Section::Cpus, b"#address-cells") => set(&mut self.cpu_addr_cells, cell(value)?)?,
            (2, Section::Cpus, b"#size-cells") => set(&mut self.cpu_size_cells, cell(value)?)?,
            (2, Section::Psci, b"status") => set(&mut self.psci_status, value)?,
            (2, Section::Psci, b"compatible") => set(&mut self.psci_compatible, value)?,
            (2, Section::Psci, b"method") => set(&mut self.psci_method, one_string(value)?)?,
            (2, Section::Psci, b"cpu_on") => set(&mut self.psci_cpu_on, cell(value)?)?,
            (3, Section::Cpus, _) if let Some(cpu) = &mut self.cpu => match name {
                b"device_type" => set(&mut cpu.device_type, one_string(value)?)?,
                b"compatible" => set(&mut cpu.compatible, one_string(value)?)?,
                b"status" => set(&mut cpu.status, value)?,
                b"reg" => set(&mut cpu.affinity, cell(value)?)?,
                b"enable-method" => set(&mut cpu.enable_method, one_string(value)?)?,
                _ => {}
            },
            _ => {}
        }
        Ok(())
    }

    fn add_cpu(&mut self, cpu: Cpu<'a>) -> Result<(), Error> {
        require_available(cpu.status)?;
        // QEMU virt with -cpu host and HVF advertises the generic
        // ARMv8 string. Keep the same PSCI, affinity and root checks.
        let model = cpu.compatible.ok_or(Error::Missing)?;
        let supported =
            model == b"arm,cortex-a72" || (cfg!(feature = "bootstrap") && model == b"arm,armv8");
        if cpu.device_type.ok_or(Error::Missing)? != b"cpu" || !supported {
            return Err(Error::Unsupported);
        }
        let affinity = cpu.affinity.ok_or(Error::Missing)? as usize;
        let expected_name = CPU_NAMES.get(affinity).ok_or(Error::Unsupported)?;
        if cpu.name != *expected_name || self.cpu_mask & (1 << affinity) != 0 {
            return Err(Error::Conflict);
        }
        self.cpu_mask |= 1 << affinity;
        if let Some(method) = cpu.enable_method {
            if method != b"psci" {
                return Err(Error::Unsupported);
            }
            self.cpu_psci_mask |= 1 << affinity;
        }
        Ok(())
    }

    pub(super) fn cpu_count(&self) -> Result<usize, Error> {
        self.cpus_seen.ok_or(Error::Missing)?;
        self.psci_seen.ok_or(Error::Missing)?;
        require_available(self.cpus_status)?;
        require_available(self.psci_status)?;
        if self.root_compatible.ok_or(Error::Missing)? != b"linux,dummy-virt"
            || self.cpu_addr_cells.ok_or(Error::Missing)? != 1
            || self.cpu_size_cells.ok_or(Error::Missing)? != 0
            || self.psci_compatible.ok_or(Error::Missing)? != PSCI_COMPATIBLE
            || self.psci_method.ok_or(Error::Missing)? != b"hvc"
            || self.psci_cpu_on.ok_or(Error::Missing)? != PSCI_CPU_ON
        {
            return Err(Error::Unsupported);
        }
        let count = self.cpu_mask.count_ones() as usize;
        if count == 0 {
            return Err(Error::Missing);
        }
        if self.cpu_mask != (1 << count) - 1 {
            return Err(Error::Conflict);
        }
        // QEMU omits enable-method on its sole CPU in a uniprocessor tree.
        if count > 1 && self.cpu_psci_mask != self.cpu_mask {
            return Err(Error::Missing);
        }
        Ok(count)
    }
}
