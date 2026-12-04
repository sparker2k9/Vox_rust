//! Paletted containers: the storage format for block states (4096
//! entries per section) and biomes (64 entries per section).
//!
//! In-memory representation: a growable palette of ids plus one palette
//! index per entry (unpacked). The packed bit layouts for the network
//! chunk packet and Anvil files are produced by
//! [`crate::paletted::encode`] with the vanilla palette-sizing rules.

/// Number of entries in a block-state container (16×16×16).
pub const BLOCK_ENTRIES: usize = 4096;
/// Number of entries in a biome container (4×4×4).
pub const BIOME_ENTRIES: usize = 64;

/// Vanilla palette width rules.
///
/// * Block states: single-value (0 bits) below 2 states; a linear
///   palette with at least 4 bits per entry up to 8 bits (256 entries);
///   the global (direct) palette above that, sized to index the whole
///   block-state registry.
/// * Biomes: single-value; linear with at least 1 bit up to 3 bits
///   (8 biomes); global above that.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PaletteKind {
    Single,
    Linear { bits: u8 },
    Global { bits: u8 },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Blocks,
    Biomes,
}

impl Kind {
    pub fn max_linear_entries(self) -> usize {
        match self {
            Kind::Blocks => 256,
            Kind::Biomes => 8,
        }
    }

    pub fn min_linear_bits(self) -> u8 {
        match self {
            Kind::Blocks => 4,
            Kind::Biomes => 1,
        }
    }

    pub fn entries(self) -> usize {
        match self {
            Kind::Blocks => BLOCK_ENTRIES,
            Kind::Biomes => BIOME_ENTRIES,
        }
    }
}

/// A paletted container (block states or biomes) for one section.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PalettedContainer {
    kind: Kind,
    /// Registry ids, one per palette slot.
    palette: Vec<i32>,
    /// Palette index per entry (into `palette`).
    indices: Vec<u16>,
    /// Total registry size, used for the global palette width.
    registry_size: usize,
}

impl PalettedContainer {
    /// Creates a container filled with `value`.
    pub fn filled(kind: Kind, value: i32, registry_size: usize) -> Self {
        PalettedContainer {
            kind,
            palette: vec![value],
            indices: vec![0; kind.entries()],
            registry_size,
        }
    }

    /// Creates a container for a network-decoded palette. The indices are
    /// zeroed until [`Self::unpack_data`] says otherwise. The palette must
    /// be non-empty.
    pub fn from_palette(
        kind: Kind,
        palette: Vec<i32>,
        registry_size: usize,
    ) -> Result<Self, String> {
        if palette.is_empty() {
            return Err("empty palette".to_string());
        }
        Ok(PalettedContainer {
            kind,
            palette,
            indices: vec![0; kind.entries()],
            registry_size,
        })
    }

    /// Registry size recorded for global-palette width calculations.
    pub fn registry_size(&self) -> usize {
        self.registry_size
    }

    pub fn kind(&self) -> Kind {
        self.kind
    }

    /// The palette (registry ids).
    pub fn palette(&self) -> &[i32] {
        &self.palette
    }

    /// The palette index of every entry.
    pub fn indices(&self) -> &[u16] {
        &self.indices
    }

    /// Registry id of the entry at `index`.
    pub fn get(&self, index: usize) -> i32 {
        self.palette[self.indices[index] as usize]
    }

    /// Sets the entry at `index`, growing the palette as needed.
    pub fn set(&mut self, index: usize, value: i32) {
        let slot = match self.palette.iter().position(|&v| v == value) {
            Some(slot) => slot,
            None => {
                self.palette.push(value);
                self.palette.len() - 1
            }
        };
        self.indices[index] = slot as u16;
    }

    /// Fills every entry with `value`.
    pub fn fill(&mut self, value: i32) {
        self.palette.clear();
        self.palette.push(value);
        self.indices.iter_mut().for_each(|i| *i = 0);
    }

    /// Whether every entry holds the same value.
    pub fn is_uniform(&self) -> bool {
        self.palette.len() <= 1
    }

    /// The single value, if uniform.
    pub fn uniform_value(&self) -> Option<i32> {
        self.is_uniform().then_some(self.palette[0])
    }

    /// The palette kind and bits-per-entry this container serializes
    /// with, following the vanilla rules.
    pub fn serialization(&self, total_registry_size: usize) -> (PaletteKind, u8) {
        if let Some(single) = self.uniform_value() {
            let _ = single;
            return (PaletteKind::Single, 0);
        }
        let needed = bits_for(self.palette.len());
        let min = self.kind.min_linear_bits();
        let max_entries = self.kind.max_linear_entries();
        if self.palette.len() <= max_entries {
            let bits = needed.max(min);
            (PaletteKind::Linear { bits }, bits)
        } else {
            let bits = bits_for(total_registry_size);
            (PaletteKind::Global { bits }, bits)
        }
    }

    /// Packs the entries into `i64` words with the vanilla rules:
    /// `64 / bits` entries per word, no entry spanning words.
    pub fn packed_data(&self, bits: u8) -> Vec<i64> {
        let bits = bits.max(1) as usize;
        let per_long = 64 / bits;
        let mask = (1u64 << bits) - 1;
        let entries = self.indices.len();
        let longs = entries.div_ceil(per_long);
        let mut out = vec![0i64; longs];
        for (entry, &index) in self.indices.iter().enumerate() {
            let word = entry / per_long;
            let shift = (entry % per_long) * bits;
            out[word] |= (((index as u64) & mask) << shift) as i64;
        }
        out
    }

    /// Unpacks `words` (produced by [`Self::packed_data`]) into indices,
    /// growing the palette as entries reference new slots.
    pub fn unpack_data(&mut self, bits: u8, words: &[i64]) -> Result<(), String> {
        let bits = bits as usize;
        if bits == 0 || bits > 64 {
            return Err(format!("invalid bits per entry {bits}"));
        }
        let per_long = 64 / bits;
        let mask = (1u64 << bits) - 1;
        let entries = self.kind.entries();
        self.indices = vec![0; entries];
        for entry in 0..entries {
            let word = entry / per_long;
            let shift = (entry % per_long) * bits;
            let Some(w) = words.get(word) else {
                return Err(format!("packed data too short for entry {entry}"));
            };
            let index = (((*w as u64) >> shift) & mask) as u16;
            if index as usize >= self.palette.len() {
                return Err(format!(
                    "palette index {index} out of range (palette has {})",
                    self.palette.len()
                ));
            }
            self.indices[entry] = index;
        }
        Ok(())
    }
}

/// Bits needed to index `values` distinct values (at least 1).
pub fn bits_for(values: usize) -> u8 {
    (usize::BITS - (values.max(2) - 1).leading_zeros()) as u8
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filled_container_is_single_value() {
        let mut c = PalettedContainer::filled(Kind::Blocks, 0, 26_000);
        assert_eq!(c.serialization(26_000), (PaletteKind::Single, 0));
        assert_eq!(c.get(123), 0);
        // Setting one entry grows the palette.
        c.set(123, 9);
        assert_eq!(c.serialization(26_000).0, PaletteKind::Linear { bits: 4 });
        assert_eq!(c.get(123), 9);
        assert_eq!(c.get(0), 0);
    }

    #[test]
    fn packing_round_trip_no_spanning() {
        // 8-bit entries: 8 per long, 256 entries -> 32 longs (linear
        // palette of 256 distinct values).
        let mut c = PalettedContainer::filled(Kind::Blocks, 0, 26_000);
        for i in 0..BLOCK_ENTRIES {
            c.set(i, (i % 256) as i32);
        }
        let (kind, bits) = c.serialization(26_000);
        assert_eq!(kind, PaletteKind::Linear { bits: 8 });
        let words = c.packed_data(bits);
        assert_eq!(words.len(), 512, "4096 8-bit entries pack into 512 longs");
        let mut back = PalettedContainer::filled(Kind::Blocks, 0, 26_000);
        back.palette = c.palette.clone();
        back.unpack_data(bits, &words).unwrap();
        assert_eq!(back.indices, c.indices);
    }

    #[test]
    fn biome_container_uses_one_bit_minimum() {
        let mut c = PalettedContainer::filled(Kind::Biomes, 5, 64);
        c.set(7, 6);
        let (kind, bits) = c.serialization(64);
        assert_eq!(kind, PaletteKind::Linear { bits: 1 });
        assert_eq!(bits, 1);
        let words = c.packed_data(bits);
        assert_eq!(words.len(), 1, "64 1-bit entries fit in one long");
    }
}
