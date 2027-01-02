//! GV11B graphics context netlist framing as used by NVIDIA Jetson R32.6.1.
//! Firmware sections are opaque bytes. Register records remain borrowed
//! little-endian data for the driver to load through its normal interfaces.
//!
//! https://github.com/OE4T/linux-nvgpu/blob/2c441a83d44857b71a599acfe76395942ea936bf/drivers/gpu/nvgpu/gk20a/gr_ctx_gk20a.h#L73-L139
//! https://github.com/OE4T/linux-nvgpu/blob/2c441a83d44857b71a599acfe76395942ea936bf/drivers/gpu/nvgpu/gk20a/gr_ctx_gk20a.c#L89
//! https://github.com/OE4T/linux-nvgpu/blob/2c441a83d44857b71a599acfe76395942ea936bf/drivers/gpu/nvgpu/gv11b/gr_ctx_gv11b.h#L31

/// The filename used by the R32.6.1 silicon driver inside the GV11B firmware directory.
pub const PRODUCTION_FILENAME: &str = "NETD_img.bin";

const HEADER_BYTES: usize = 8;
const DESCRIPTOR_BYTES: usize = 12;
// The R32 loader describes 36 known region IDs. Leave room for opaque
// records and bound the work needed to check the table for intersections.
const MAX_REGIONS: usize = 64;

#[repr(u32)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Section {
    FecsData,
    FecsInstructions,
    GpccsData,
    GpccsInstructions,
    SwBundleInit,
    SwCtxLoad,
    SwNonCtxLoad,
    SwMethodInit,
    CtxRegSys,
    CtxRegGpc,
    CtxRegTpc,
    CtxRegZcullGpc,
    CtxRegPmSys,
    CtxRegPmGpc,
    CtxRegPmTpc,
    MajorVersion,
    BufferSize,
    CtxswRegBaseIndex,
    NetlistNumber,
    CtxRegPpc,
    CtxRegPmPpc,
    NvperfCtxRegSys,
    NvperfFbpCtxRegs,
    NvperfCtxRegGpc,
    NvperfFbpRouter,
    NvperfGpcRouter,
    CtxRegPmLtc,
    CtxRegPmFbpa,
    SwVeidBundleInit,
    NvperfSysRouter,
    NvperfPma,
    CtxRegPmRop,
    CtxRegPmUcGpc,
    CtxRegEtpc,
    SwBundle64Init,
    NvperfPmCau,
}

impl Section {
    pub const ALL: [Self; 36] = [
        Self::FecsData,
        Self::FecsInstructions,
        Self::GpccsData,
        Self::GpccsInstructions,
        Self::SwBundleInit,
        Self::SwCtxLoad,
        Self::SwNonCtxLoad,
        Self::SwMethodInit,
        Self::CtxRegSys,
        Self::CtxRegGpc,
        Self::CtxRegTpc,
        Self::CtxRegZcullGpc,
        Self::CtxRegPmSys,
        Self::CtxRegPmGpc,
        Self::CtxRegPmTpc,
        Self::MajorVersion,
        Self::BufferSize,
        Self::CtxswRegBaseIndex,
        Self::NetlistNumber,
        Self::CtxRegPpc,
        Self::CtxRegPmPpc,
        Self::NvperfCtxRegSys,
        Self::NvperfFbpCtxRegs,
        Self::NvperfCtxRegGpc,
        Self::NvperfFbpRouter,
        Self::NvperfGpcRouter,
        Self::CtxRegPmLtc,
        Self::CtxRegPmFbpa,
        Self::SwVeidBundleInit,
        Self::NvperfSysRouter,
        Self::NvperfPma,
        Self::CtxRegPmRop,
        Self::CtxRegPmUcGpc,
        Self::CtxRegEtpc,
        Self::SwBundle64Init,
        Self::NvperfPmCau,
    ];

    pub fn from_id(id: u32) -> Option<Self> {
        Self::ALL.get(id as usize).copied()
    }

    pub const fn encoding(self) -> Encoding {
        match self {
            Self::FecsData | Self::FecsInstructions | Self::GpccsData | Self::GpccsInstructions => {
                Encoding::Firmware
            }
            Self::SwBundleInit
            | Self::SwNonCtxLoad
            | Self::SwMethodInit
            | Self::SwVeidBundleInit => Encoding::AddressValue,
            Self::SwBundle64Init => Encoding::AddressValue64,
            Self::MajorVersion
            | Self::BufferSize
            | Self::CtxswRegBaseIndex
            | Self::NetlistNumber => Encoding::Scalar,
            _ => Encoding::AddressIndexValue,
        }
    }
}

/// The mandatory sections for this driver's stock GV11B loading profile.
/// The stock sets also provide context and performance tables, whose exact
/// inventory varies by file. All present tables are validated.
pub const REQUIRED_SECTIONS: [Section; 14] = [
    Section::FecsData,
    Section::FecsInstructions,
    Section::GpccsData,
    Section::GpccsInstructions,
    Section::SwBundleInit,
    Section::SwCtxLoad,
    Section::SwNonCtxLoad,
    Section::SwMethodInit,
    Section::SwVeidBundleInit,
    Section::SwBundle64Init,
    Section::MajorVersion,
    Section::BufferSize,
    Section::CtxswRegBaseIndex,
    Section::NetlistNumber,
];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Encoding {
    /// Raw bytes. A word-oriented uploader pads the last word with zeroes.
    Firmware,
    /// Two dwords per record, address and value.
    AddressValue,
    /// Three dwords per record, address, index and value.
    AddressIndexValue,
    /// Three dwords per record, address and low/high value halves.
    AddressValue64,
    /// One little-endian dword.
    Scalar,
}

impl Encoding {
    fn valid_length(self, len: usize) -> bool {
        match self {
            Self::Firmware => len != 0,
            Self::AddressValue => len.is_multiple_of(8),
            Self::AddressIndexValue | Self::AddressValue64 => len.is_multiple_of(12),
            Self::Scalar => len == 4,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    TruncatedHeader,
    UnsupportedVersion(u32),
    TooManyRegions(u32),
    TruncatedTable,
    InvalidRange(u32),
    DuplicateRegion(u32),
    OverlappingRegions { first: u32, second: u32 },
    InvalidLength(Section),
    MissingSection(Section),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Metadata {
    pub container_version: u32,
    pub major_version: u32,
    /// The netlist value prior to the driver's golden context size query.
    pub buffer_size_marker: u32,
    pub context_register_base: u32,
    pub netlist_number: u32,
}

#[derive(Clone, Copy)]
pub struct Firmware<'a> {
    pub fecs_data: &'a [u8],
    pub fecs_instructions: &'a [u8],
    pub gpccs_data: &'a [u8],
    pub gpccs_instructions: &'a [u8],
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Region<'a> {
    pub id: u32,
    pub offset: usize,
    pub bytes: &'a [u8],
}

impl Region<'_> {
    pub fn section(self) -> Option<Section> {
        Section::from_id(self.id)
    }
}

#[derive(Clone, Copy)]
struct Descriptor {
    id: u32,
    size: usize,
    offset: usize,
}

impl Descriptor {
    fn decode(raw: &[u8; DESCRIPTOR_BYTES]) -> Self {
        let (words, _) = raw.as_chunks::<4>();
        Self {
            id: u32::from_le_bytes(words[0]),
            size: u32::from_le_bytes(words[1]) as usize,
            offset: u32::from_le_bytes(words[2]) as usize,
        }
    }

    fn region(self, input: &[u8]) -> Region<'_> {
        Region {
            id: self.id,
            offset: self.offset,
            bytes: &input[self.offset..self.offset + self.size],
        }
    }
}

/// A validated, borrowed R32 GV11B netlist.
pub struct Netlist<'a> {
    data: &'a [u8],
    descriptors: &'a [[u8; DESCRIPTOR_BYTES]],
    metadata: Metadata,
    firmware: Firmware<'a>,
}

impl<'a> Netlist<'a> {
    pub fn parse(data: &'a [u8]) -> Result<Self, Error> {
        let header = data
            .first_chunk::<HEADER_BYTES>()
            .ok_or(Error::TruncatedHeader)?;
        let (header_words, _) = header.as_chunks::<4>();
        let version = u32::from_le_bytes(header_words[0]);
        if version != 0 {
            return Err(Error::UnsupportedVersion(version));
        }
        let count = u32::from_le_bytes(header_words[1]);
        if count as usize > MAX_REGIONS {
            return Err(Error::TooManyRegions(count));
        }
        let payload_start = HEADER_BYTES + count as usize * DESCRIPTOR_BYTES;
        let table = data
            .get(HEADER_BYTES..payload_start)
            .ok_or(Error::TruncatedTable)?;
        let (descriptors, _) = table.as_chunks::<DESCRIPTOR_BYTES>();

        for (index, raw) in descriptors.iter().enumerate() {
            let current = Descriptor::decode(raw);
            let end = current
                .offset
                .checked_add(current.size)
                .ok_or(Error::InvalidRange(current.id))?;
            if current.offset < payload_start || end > data.len() {
                return Err(Error::InvalidRange(current.id));
            }
            if let Some(section) = Section::from_id(current.id)
                && !section.encoding().valid_length(current.size)
            {
                return Err(Error::InvalidLength(section));
            }
            for previous in descriptors[..index].iter().map(Descriptor::decode) {
                if previous.id == current.id {
                    return Err(Error::DuplicateRegion(current.id));
                }
                if current.size != 0
                    && previous.size != 0
                    && current.offset < previous.offset + previous.size
                    && previous.offset < end
                {
                    return Err(Error::OverlappingRegions {
                        first: previous.id,
                        second: current.id,
                    });
                }
            }
        }

        let required = |section| {
            Self::find(data, descriptors, section)
                .filter(|region| !region.bytes.is_empty())
                .ok_or(Error::MissingSection(section))
        };
        for section in REQUIRED_SECTIONS {
            required(section)?;
        }
        let scalar = |section| {
            let bytes: &[u8; 4] = required(section)?
                .bytes
                .first_chunk()
                .ok_or(Error::InvalidLength(section))?;
            Ok(u32::from_le_bytes(*bytes))
        };
        let metadata = Metadata {
            container_version: version,
            major_version: scalar(Section::MajorVersion)?,
            buffer_size_marker: scalar(Section::BufferSize)?,
            context_register_base: scalar(Section::CtxswRegBaseIndex)?,
            netlist_number: scalar(Section::NetlistNumber)?,
        };
        let firmware = Firmware {
            fecs_data: required(Section::FecsData)?.bytes,
            fecs_instructions: required(Section::FecsInstructions)?.bytes,
            gpccs_data: required(Section::GpccsData)?.bytes,
            gpccs_instructions: required(Section::GpccsInstructions)?.bytes,
        };
        Ok(Self {
            data,
            descriptors,
            metadata,
            firmware,
        })
    }

    fn find(
        data: &'a [u8],
        descriptors: &[[u8; DESCRIPTOR_BYTES]],
        section: Section,
    ) -> Option<Region<'a>> {
        descriptors
            .iter()
            .map(Descriptor::decode)
            .find(|entry| entry.id == section as u32)
            .map(|entry| entry.region(data))
    }

    pub fn section(&self, section: Section) -> Option<Region<'a>> {
        Self::find(self.data, self.descriptors, section)
    }

    pub fn regions(&self) -> impl ExactSizeIterator<Item = Region<'a>> + '_ {
        self.descriptors
            .iter()
            .map(|raw| Descriptor::decode(raw).region(self.data))
    }

    pub fn metadata(&self) -> Metadata {
        self.metadata
    }

    pub fn firmware(&self) -> Firmware<'a> {
        self.firmware
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn put(data: &mut [u8], offset: usize, value: u32) {
        data[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }

    fn fixture() -> Vec<u8> {
        let count = REQUIRED_SECTIONS.len() + 2;
        let mut image = vec![0; HEADER_BYTES + count * DESCRIPTOR_BYTES];
        put(&mut image, 4, count as u32);
        for (index, section) in REQUIRED_SECTIONS
            .iter()
            .map(|&section| (section as u32, Some(section.encoding())))
            .chain([
                (100, None),
                (
                    Section::CtxRegPmFbpa as u32,
                    Some(Encoding::AddressIndexValue),
                ),
            ])
            .enumerate()
        {
            let (id, encoding) = section;
            let offset = image.len();
            let size = match encoding {
                Some(Encoding::Firmware) | None => 3,
                Some(Encoding::AddressValue) => 8,
                Some(Encoding::AddressIndexValue | Encoding::AddressValue64) => 12,
                Some(Encoding::Scalar) => 4,
            };
            image.resize(offset + size, 0);
            let descriptor = HEADER_BYTES + index * DESCRIPTOR_BYTES;
            put(&mut image, descriptor, id);
            put(&mut image, descriptor + 4, size as u32);
            put(&mut image, descriptor + 8, offset as u32);
            if encoding == Some(Encoding::Scalar) {
                put(&mut image, offset, id + 1000);
            }
        }
        image
    }

    fn parse_error(input: &[u8]) -> Error {
        match Netlist::parse(input) {
            Ok(_) => panic!("expected invalid netlist"),
            Err(error) => error,
        }
    }

    #[test]
    fn decodes_unaligned_sections_and_lists_opaque_regions() {
        let input = fixture();
        let netlist = Netlist::parse(&input).unwrap();
        assert_eq!(
            netlist.metadata(),
            Metadata {
                container_version: 0,
                major_version: 1015,
                buffer_size_marker: 1016,
                context_register_base: 1017,
                netlist_number: 1018,
            }
        );
        assert_eq!(netlist.firmware().fecs_instructions.len(), 3);
        let instructions = netlist.section(Section::FecsInstructions).unwrap();
        assert!(!instructions.offset.is_multiple_of(4));
        assert_eq!(netlist.section(Section::SwCtxLoad).unwrap().bytes.len(), 12);
        assert_eq!(netlist.regions().len(), REQUIRED_SECTIONS.len() + 2);
        let opaque = netlist.regions().find(|entry| entry.id == 100).unwrap();
        assert_eq!(opaque.section(), None);
        assert_eq!(opaque.bytes.len(), 3);
        assert_eq!(netlist.section(Section::CtxRegSys), None);
    }

    #[test]
    fn rejects_invalid_header_descriptors_and_missing_sections() {
        let input = fixture();
        assert_eq!(parse_error(&input[..7]), Error::TruncatedHeader);
        assert_eq!(parse_error(&input[..9]), Error::TruncatedTable);
        assert_eq!(
            parse_error(&input[..input.len() - 1]),
            Error::InvalidRange(27)
        );
        let mut altered = input.clone();
        put(&mut altered, 0, 1);
        assert_eq!(parse_error(&altered), Error::UnsupportedVersion(1));
        altered = input.clone();
        put(&mut altered, 4, u32::MAX);
        assert_eq!(parse_error(&altered), Error::TooManyRegions(u32::MAX));
        altered = input.clone();
        put(&mut altered, HEADER_BYTES + 8, 0);
        assert_eq!(parse_error(&altered), Error::InvalidRange(0));
        altered = input.clone();
        put(&mut altered, HEADER_BYTES + 4, u32::MAX);
        assert_eq!(parse_error(&altered), Error::InvalidRange(0));
        altered = input.clone();
        put(&mut altered, HEADER_BYTES + DESCRIPTOR_BYTES, 0);
        assert_eq!(parse_error(&altered), Error::DuplicateRegion(0));
        altered = input.clone();
        let first_offset = u32::from_le_bytes(*input[HEADER_BYTES + 8..].first_chunk().unwrap());
        put(
            &mut altered,
            HEADER_BYTES + DESCRIPTOR_BYTES + 8,
            first_offset + 1,
        );
        assert_eq!(
            parse_error(&altered),
            Error::OverlappingRegions {
                first: 0,
                second: 1
            },
        );
        altered = input.clone();
        put(&mut altered, HEADER_BYTES, 200);
        assert_eq!(
            parse_error(&altered),
            Error::MissingSection(Section::FecsData)
        );
        altered = input;
        put(&mut altered, HEADER_BYTES + 4 * DESCRIPTOR_BYTES + 4, 7);
        assert_eq!(
            parse_error(&altered),
            Error::InvalidLength(Section::SwBundleInit)
        );
    }

    #[test]
    #[ignore = "requires installed R32.6.1 NET images in KERUBA_GV11B_NETLIST_TEST_DIR"]
    fn all_four_stock_netlists() {
        let directory = std::path::PathBuf::from(
            std::env::var_os("KERUBA_GV11B_NETLIST_TEST_DIR").expect("installed netlist directory"),
        );
        for filename in [
            "NETA_img.bin",
            "NETB_img.bin",
            "NETC_img.bin",
            PRODUCTION_FILENAME,
        ] {
            let input = std::fs::read(directory.join(filename)).unwrap();
            let netlist = Netlist::parse(&input).unwrap();
            let meta = netlist.metadata();
            let firmware = netlist.firmware();
            assert_eq!(meta.container_version, 0);
            assert_eq!(meta.buffer_size_marker, 4);
            assert_eq!(meta.context_register_base, 0);
            assert!(meta.netlist_number > 0);
            assert!(
                !firmware.fecs_instructions.is_empty() && !firmware.gpccs_instructions.is_empty()
            );
            eprintln!(
                "{filename}: bytes={} regions={} container={} major={:#010x} netlist={:#x} FECS inst/data={}/{} GPCCS inst/data={}/{}",
                input.len(),
                netlist.regions().len(),
                meta.container_version,
                meta.major_version,
                meta.netlist_number,
                firmware.fecs_instructions.len(),
                firmware.fecs_data.len(),
                firmware.gpccs_instructions.len(),
                firmware.gpccs_data.len(),
            );
        }
    }
}
