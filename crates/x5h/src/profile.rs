//! Device profiles: geometry, wire encoding and default knobs per model.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Profile {
    pub key: &'static str,
    pub name: &'static str,
    /// Print head width in dots.
    pub width: u16,
    /// Dots per inch.
    pub dpi: u16,
    /// Bytes per RFCOMM write.
    pub chunk: usize,
    /// Delay between writes, milliseconds.
    pub delay_ms: u64,
    /// Motor speed (1..=30).
    pub speed: u8,
    /// Thermal energy.
    pub energy: u16,
    /// Blackening level (1..=5).
    pub blackening: u8,
    /// Paper advances after the page.
    pub post_feed: u8,
    /// Prefer `0xBF` RLE line packets.
    pub rle: bool,
    /// Bit order inside a packed line.
    pub lsb_first: bool,
    /// Model is reachable over classic SPP/RFCOMM.
    pub use_spp: bool,
}

impl Profile {
    /// `X5h` / `pocket printer` family — what the GuKKK mini photo printer reports.
    pub const D1: Profile = Profile {
        key: "d1",
        name: "X5h / pocket printer (384 px, SPP)",
        width: 384,
        dpi: 200,
        chunk: 180,
        delay_ms: 4,
        speed: 10,
        energy: 5000,
        blackening: 3,
        post_feed: 2,
        rle: true,
        lsb_first: true,
        use_spp: true,
    };

    /// `X5` — same head, BLE-only variant, higher energy.
    pub const X5: Profile = Profile {
        key: "x5",
        name: "X5 (384 px, BLE)",
        width: 384,
        dpi: 200,
        chunk: 123,
        delay_ms: 6,
        speed: 10,
        energy: 7500,
        blackening: 3,
        post_feed: 2,
        rle: true,
        lsb_first: true,
        use_spp: false,
    };

    /// `X6h` — 384 px, SPP, stronger energy.
    pub const X6H: Profile = Profile {
        key: "x6h",
        name: "X6h (384 px, SPP)",
        width: 384,
        dpi: 200,
        chunk: 180,
        delay_ms: 4,
        speed: 10,
        energy: 9500,
        blackening: 3,
        post_feed: 2,
        rle: true,
        lsb_first: true,
        use_spp: true,
    };

    pub const ALL: &'static [Profile] = &[Profile::D1, Profile::X5, Profile::X6H];

    pub fn by_key(key: &str) -> Option<&'static Profile> {
        Profile::ALL.iter().find(|p| p.key.eq_ignore_ascii_case(key))
    }

    /// Pick a profile from an advertised Bluetooth name (`X5h-0000`, `X6H`, …).
    pub fn from_advertised_name(name: &str) -> &'static Profile {
        let upper = name.to_ascii_uppercase();
        let base = upper.split('-').next().unwrap_or(&upper).trim().to_string();
        match base.as_str() {
            "X6H" | "X6HP" | "X7H" | "X5HP" => &Profile::X6H,
            "X5" => &Profile::X5,
            _ => &Profile::D1,
        }
    }

    /// Names this family is commonly advertised with.
    pub const NAME_HINTS: &'static [&'static str] =
        &["X5H", "X5", "X6H", "X7H", "X5HP", "X6HP", "POCKET PRINTER", "MX10"];
}

impl Default for Profile {
    fn default() -> Self {
        Profile::D1
    }
}
