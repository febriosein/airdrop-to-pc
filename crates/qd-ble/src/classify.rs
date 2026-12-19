//! Recognises the advertisements relevant to QuickDrop.

use crate::Advertisement;

pub const COMPANY_APPLE: u16 = 0x004C;
pub const COMPANY_MICROSOFT: u16 = 0x0006;
pub const COMPANY_SAMSUNG: u16 = 0x0075;
/// 16-bit service UUID used by Google Nearby (Fast Pair, Quick Share).
pub const UUID_GOOGLE_NEARBY: u16 = 0xFE2C;

/// AD types.
pub const AD_INCOMPLETE_UUID16: u8 = 0x02;
pub const AD_COMPLETE_UUID16: u8 = 0x03;
pub const AD_SERVICE_DATA_UUID16: u8 = 0x16;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Kind {
    /// Apple Continuity type 0x05: an iPhone/Mac with the AirDrop sheet open.
    AppleAirDrop,
    /// 0x10: sent by most iPhones all the time.
    AppleNearbyInfo,
    AppleNearbyAction,
    AppleHandoff,
    AppleProximityPairing,
    AppleFindMy,
    AppleOther(u8),
    /// Google Nearby service data / UUID `0xFE2C` (Quick Share, Fast Pair).
    GoogleNearby,
    /// Microsoft CDP beacon (Windows "Nearby sharing", Phone Link, Swift Pair).
    Microsoft,
    Samsung,
}

impl Kind {
    pub fn label(self) -> String {
        match self {
            Self::AppleAirDrop => "Apple AirDrop (0x05) — panel AirDrop terbuka".into(),
            Self::AppleNearbyInfo => "Apple Nearby Info (0x10)".into(),
            Self::AppleNearbyAction => "Apple Nearby Action (0x0F)".into(),
            Self::AppleHandoff => "Apple Handoff (0x0C)".into(),
            Self::AppleProximityPairing => "Apple Proximity Pairing (0x07)".into(),
            Self::AppleFindMy => "Apple Find My (0x12)".into(),
            Self::AppleOther(t) => format!("Apple lain (0x{t:02X})"),
            Self::GoogleNearby => "Google Nearby / Quick Share (FE2C)".into(),
            Self::Microsoft => "Microsoft CDP".into(),
            Self::Samsung => "Samsung".into(),
        }
    }
}

/// Apple manufacturer data is a sequence of (type, length, value) entries.
fn apple_types(data: &[u8]) -> Vec<u8> {
    let mut types = Vec::new();
    let mut rest = data;
    while rest.len() >= 2 {
        let (kind, len) = (rest[0], rest[1] as usize);
        types.push(kind);
        rest = rest.get(2 + len..).unwrap_or_default();
    }
    types
}

fn apple_kind(t: u8) -> Kind {
    match t {
        0x05 => Kind::AppleAirDrop,
        0x07 => Kind::AppleProximityPairing,
        0x0C => Kind::AppleHandoff,
        0x0F => Kind::AppleNearbyAction,
        0x10 => Kind::AppleNearbyInfo,
        0x12 => Kind::AppleFindMy,
        other => Kind::AppleOther(other),
    }
}

fn lists_uuid16(data: &[u8], uuid: u16) -> bool {
    data.chunks_exact(2)
        .any(|c| u16::from_le_bytes([c[0], c[1]]) == uuid)
}

/// Every recognised kind in one advertisement (deduplicated, sorted).
pub fn classify(adv: &Advertisement) -> Vec<Kind> {
    let mut kinds = Vec::new();
    for (company, data) in &adv.manufacturer_data {
        match *company {
            COMPANY_APPLE => kinds.extend(apple_types(data).into_iter().map(apple_kind)),
            COMPANY_MICROSOFT => kinds.push(Kind::Microsoft),
            COMPANY_SAMSUNG => kinds.push(Kind::Samsung),
            _ => {}
        }
    }
    for (ad_type, data) in &adv.sections {
        let google = match *ad_type {
            AD_SERVICE_DATA_UUID16 => {
                data.len() >= 2 && u16::from_le_bytes([data[0], data[1]]) == UUID_GOOGLE_NEARBY
            }
            AD_INCOMPLETE_UUID16 | AD_COMPLETE_UUID16 => lists_uuid16(data, UUID_GOOGLE_NEARBY),
            _ => false,
        };
        if google {
            kinds.push(Kind::GoogleNearby);
        }
    }
    kinds.sort();
    kinds.dedup();
    kinds
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn apple_tlv_entries() {
        let adv = Advertisement {
            manufacturer_data: vec![(
                COMPANY_APPLE,
                // AirDrop (len 18) followed by Nearby Info (len 2)
                [vec![0x05, 0x12], vec![0; 18], vec![0x10, 0x02, 0xAA, 0xBB]].concat(),
            )],
            ..Default::default()
        };
        assert_eq!(
            classify(&adv),
            vec![Kind::AppleAirDrop, Kind::AppleNearbyInfo]
        );
    }

    #[test]
    fn truncated_apple_data_does_not_panic() {
        let adv = Advertisement {
            manufacturer_data: vec![(COMPANY_APPLE, vec![0x10, 0x09, 0x01])],
            ..Default::default()
        };
        assert_eq!(classify(&adv), vec![Kind::AppleNearbyInfo]);
    }

    #[test]
    fn google_nearby_service_data_and_uuid_list() {
        let service_data = Advertisement {
            sections: vec![(AD_SERVICE_DATA_UUID16, vec![0x2C, 0xFE, 0xFC, 0x12])],
            ..Default::default()
        };
        assert_eq!(classify(&service_data), vec![Kind::GoogleNearby]);

        let uuid_list = Advertisement {
            sections: vec![(AD_COMPLETE_UUID16, vec![0x0F, 0x18, 0x2C, 0xFE])],
            ..Default::default()
        };
        assert_eq!(classify(&uuid_list), vec![Kind::GoogleNearby]);

        let other = Advertisement {
            sections: vec![(AD_SERVICE_DATA_UUID16, vec![0x2D, 0xFE])],
            ..Default::default()
        };
        assert!(classify(&other).is_empty());
    }
}
