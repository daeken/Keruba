//! DWMAC4 normal descriptors for polled, single-buffer Ethernet.
//!
//! Words use CPU byte order. The ring driver converts each word to little-endian
//! at the DMA boundary, publishes OWN after the other fields, and synchronizes
//! with DMA before reading completed buffers. RX assumes ACS and CST are clear
//! in the MAC configuration, so the reported length includes the FCS.

pub type Words = [u32; 4];

/// DMA ownership bit in word 3.
pub const OWN: u32 = 1 << 31;

const CONTEXT: u32 = 1 << 30;
const FIRST: u32 = 1 << 29;
const LAST: u32 = 1 << 28;
const SINGLE: u32 = FIRST | LAST;
const RX_BUFFER_VALID: u32 = 1 << 24;
const PACKET_LENGTH: u32 = (1 << 15) - 1;
const ERROR_SUMMARY: u32 = 1 << 15;
const TX_ERRORS: u32 = ERROR_SUMMARY | (0x7f << 8) | 0b1101;
const RX_ERRORS: u32 = ERROR_SUMMARY | (0x3f << 19);

const HEADER_LEN: usize = 14;
const FCS_LEN: usize = 4;
const MAX_BUFFER_LEN: usize = (1 << 14) - 1;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    InvalidLength,
    AddressOverflow,
    Context,
    Fragment,
    Hardware(u32),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RxFrame {
    /// Bytes to deliver to the Ethernet stack, excluding the FCS.
    pub len: usize,
    /// Bytes written by DMA, including the FCS.
    pub wire_len: usize,
}

fn buffer_words(dma: u64, len: usize, minimum: usize) -> Result<Words, Error> {
    if !(minimum..=MAX_BUFFER_LEN).contains(&len) {
        return Err(Error::InvalidLength);
    }
    if dma.checked_add((len - 1) as u64).is_none() {
        return Err(Error::AddressOverflow);
    }
    Ok([dma as u32, (dma >> 32) as u32, 0, 0])
}

/// Prepare a TX descriptor with OWN clear. The MAC pads short frames and adds FCS.
pub fn tx_words(dma: u64, len: usize) -> Result<Words, Error> {
    let mut words = buffer_words(dma, len, HEADER_LEN)?;
    words[2] = len as u32;
    words[3] = SINGLE | len as u32;
    Ok(words)
}

/// Prepare an RX descriptor with OWN clear.
///
/// Set DMA channel RBSZ to the supplied buffer length before posting buffers.
pub fn rx_words(dma: u64, buffer_len: usize) -> Result<Words, Error> {
    let mut words = buffer_words(dma, buffer_len, HEADER_LEN + FCS_LEN)?;
    words[3] = RX_BUFFER_VALID;
    Ok(words)
}

fn completion(status: u32, errors: u32) -> Option<Result<(), Error>> {
    if status & OWN != 0 {
        return None;
    }
    let result = if status & CONTEXT != 0 {
        Err(Error::Context)
    } else if status & SINGLE != SINGLE {
        Err(Error::Fragment)
    } else if status & errors != 0 {
        Err(Error::Hardware(status))
    } else {
        Ok(())
    };
    Some(result)
}

/// Interpret TX write-back word 3. A DMA-owned descriptor returns None.
pub fn tx_completion(status: u32) -> Option<Result<(), Error>> {
    completion(status, TX_ERRORS)
}

/// Interpret RX write-back word 3. A DMA-owned descriptor returns None.
///
/// Pass the buffer length used when posting this descriptor.
pub fn rx_completion(status: u32, buffer_len: usize) -> Option<Result<RxFrame, Error>> {
    if let Err(error) = completion(status, RX_ERRORS)? {
        return Some(Err(error));
    }
    let wire_len = (status & PACKET_LENGTH) as usize;
    if !(HEADER_LEN + FCS_LEN..=MAX_BUFFER_LEN).contains(&buffer_len)
        || !(HEADER_LEN + FCS_LEN..=buffer_len).contains(&wire_len)
    {
        return Some(Err(Error::InvalidLength));
    }
    Some(Ok(RxFrame {
        len: wire_len - FCS_LEN,
        wire_len,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prepare_polled_single_buffer_descriptors() {
        let dma = 0x1234_5678_9abc_def0;
        assert_eq!(
            tx_words(dma, 60),
            Ok([0x9abc_def0, 0x1234_5678, 60, 0x3000_003c])
        );
        assert_eq!(
            rx_words(dma, 2048),
            Ok([0x9abc_def0, 0x1234_5678, 0, 0x0100_0000])
        );
    }

    #[test]
    fn poll_before_and_after_a_full_ethernet_frame() {
        let tx = tx_words(0x1000, 1514).unwrap();
        assert_eq!(tx_completion(tx[3] | OWN), None);
        assert_eq!(tx_completion(SINGLE), Some(Ok(())));

        let rx = rx_words(0x2000, 2048).unwrap();
        assert_eq!(rx_completion(rx[3] | OWN, 2048), None);
        assert_eq!(
            rx_completion(SINGLE | 1518, 2048),
            Some(Ok(RxFrame {
                len: 1514,
                wire_len: 1518
            }))
        );
    }

    #[test]
    fn validate_buffer_ranges_and_lengths() {
        assert_eq!(tx_words(0, 0), Err(Error::InvalidLength));
        assert_eq!(tx_words(0, 13), Err(Error::InvalidLength));
        assert_eq!(tx_words(0, 0x4000), Err(Error::InvalidLength));
        assert_eq!(rx_words(0, 17), Err(Error::InvalidLength));
        assert_eq!(rx_words(0, 0x4000), Err(Error::InvalidLength));
        assert_eq!(tx_words(u64::MAX - 12, 14), Err(Error::AddressOverflow));
        assert_eq!(rx_words(u64::MAX - 2046, 2048), Err(Error::AddressOverflow));
        assert!(tx_words(u64::MAX - 13, 14).is_ok());
        assert!(tx_words(0, 0x3fff).is_ok());
        assert!(rx_words(0, 0x3fff).is_ok());
    }

    #[test]
    fn ownership_takes_precedence_over_write_back_fields() {
        let owned = OWN | CONTEXT | SINGLE | RX_ERRORS;
        assert_eq!(tx_completion(owned), None);
        assert_eq!(rx_completion(owned, 2048), None);
    }

    #[test]
    fn validate_tx_write_back() {
        assert_eq!(tx_completion(SINGLE), Some(Ok(())));
        // Successful retries and deferral are informational.
        assert_eq!(tx_completion(SINGLE | 0x32), Some(Ok(())));
        let underflow = SINGLE | ERROR_SUMMARY | (1 << 2);
        assert_eq!(
            tx_completion(underflow),
            Some(Err(Error::Hardware(underflow)))
        );
        assert_eq!(tx_completion(CONTEXT), Some(Err(Error::Context)));
        assert_eq!(tx_completion(FIRST), Some(Err(Error::Fragment)));
        assert_eq!(tx_completion(LAST), Some(Err(Error::Fragment)));
    }

    #[test]
    fn validate_rx_write_back() {
        let status = SINGLE | 64;
        assert_eq!(
            rx_completion(status, 2048),
            Some(Ok(RxFrame {
                len: 60,
                wire_len: 64
            }))
        );
        assert!(matches!(rx_completion(status, 64), Some(Ok(_))));
        assert_eq!(rx_completion(status, 63), Some(Err(Error::InvalidLength)));
        assert_eq!(
            rx_completion(SINGLE | 17, 2048),
            Some(Err(Error::InvalidLength))
        );
        assert_eq!(rx_completion(CONTEXT | 64, 2048), Some(Err(Error::Context)));
        assert_eq!(rx_completion(FIRST | 64, 2048), Some(Err(Error::Fragment)));
        assert_eq!(rx_completion(LAST | 64, 2048), Some(Err(Error::Fragment)));
        let bad_crc = status | (1 << 24);
        assert_eq!(
            rx_completion(bad_crc, 2048),
            Some(Err(Error::Hardware(bad_crc)))
        );
        let overflow = status | ERROR_SUMMARY | (1 << 21);
        assert_eq!(
            rx_completion(overflow, 2048),
            Some(Err(Error::Hardware(overflow)))
        );
    }
}
