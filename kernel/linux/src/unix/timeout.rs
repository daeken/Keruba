//! Linux LP64 SO_RCVTIMEO_OLD and _NEW both use two signed 64-bit
//! timeval fields. The reference profiles use CONFIG_HZ=250.
const HZ: i64 = 250;
const USEC_PER_TICK: i64 = 1_000_000 / HZ;

#[derive(Clone, Copy)]
pub(crate) struct ReceiveTimeout(i64);

impl ReceiveTimeout {
    pub(crate) const UNLIMITED: Self = Self(i64::MAX);

    pub(crate) fn decode(bytes: [u8; 16]) -> Result<Self, i32> {
        let sec = i64::from_le_bytes(bytes[..8].try_into().unwrap());
        let usec = i64::from_le_bytes(bytes[8..].try_into().unwrap());
        if !(0..1_000_000).contains(&usec) {
            return Err(33); // EDOM, as in sock_set_timeout.
        }
        if sec < 0 {
            return Ok(Self(0)); // Expire immediately on an empty receive.
        }
        if (sec == 0 && usec == 0) || sec >= i64::MAX / HZ - 1 {
            return Ok(Self::UNLIMITED);
        }
        Ok(Self(sec * HZ + (usec + USEC_PER_TICK - 1) / USEC_PER_TICK))
    }

    pub(crate) fn timeval(self) -> [u8; 16] {
        let ticks = if self.0 == i64::MAX { 0 } else { self.0 };
        let mut bytes = [0; 16];
        bytes[..8].copy_from_slice(&(ticks / HZ).to_le_bytes());
        bytes[8..].copy_from_slice(&((ticks % HZ) * USEC_PER_TICK).to_le_bytes());
        bytes
    }

    pub(crate) fn deadline(self, now: u64) -> Option<u64> {
        (self.0 != i64::MAX).then(|| {
            now.saturating_add((self.0 as u64).saturating_mul(USEC_PER_TICK as u64 * 1000))
        })
    }
}
