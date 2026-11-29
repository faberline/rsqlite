//! One page of an index B-tree: its cells, as values and as bytes.

use super::page::page_header_offset;
use crate::error::{Error, Result};
use crate::format::{read_varint, write_varint};

const LEAF: u8 = 0x0a;
const INTERIOR: u8 = 0x02;
const TABLE_LEAF: u8 = 0x0d;
const TABLE_INTERIOR: u8 = 0x05;

fn be16(bytes: &[u8], at: usize) -> usize {
    usize::from(u16::from_be_bytes([bytes[at], bytes[at + 1]]))
}

fn be32(bytes: &[u8], at: usize) -> u32 {
    u32::from_be_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
}

impl IndexCell {
    fn parse(
        bytes: &[u8],
        usable: usize,
        interior: bool,
        corrupt: &dyn Fn(&str) -> Error,
    ) -> Result<IndexCell> {
        let (left_child, bytes) = if interior {
            let child = bytes
                .get(..4)
                .ok_or_else(|| corrupt("a cell goes past the end of the page"))?;
            (be32(child, 0), &bytes[4..])
        } else {
            (0, bytes)
        };
        let (payload_size, n) = read_varint(bytes)?;
        let payload_size =
            usize::try_from(payload_size).map_err(|_| corrupt("a negative payload size"))?;
        let local_size = index_local_payload_size(usable, payload_size);
        let local = bytes
            .get(n..n + local_size)
            .ok_or_else(|| corrupt("a cell goes past the end of the page"))?;
        let overflow = if local_size < payload_size {
            let pointer = bytes
                .get(n + local_size..n + local_size + 4)
                .ok_or_else(|| corrupt("a cell goes past the end of the page"))?;
            be32(pointer, 0)
        } else {
            0
        };
        Ok(IndexCell {
            left_child,
            payload_size,
            local: local.to_vec(),
            overflow,
        })
    }

    fn write(&self, interior: bool, out: &mut Vec<u8>) {
        if interior {
            out.extend_from_slice(&self.left_child.to_be_bytes());
        }
        write_varint(self.payload_size as i64, out);
        out.extend_from_slice(&self.local);
        if self.local.len() < self.payload_size {
            out.extend_from_slice(&self.overflow.to_be_bytes());
        }
    }
}

/// One entry of an index page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IndexCell {
    /// The child page for keys less than this entry. 0 in a leaf page.
    pub left_child: u32,
    /// The size of the whole payload, with the part in overflow pages.
    pub payload_size: usize,
    /// The part of the payload that is in the page. Rule: `local` is the first
    /// `index_local_payload_size(usable, payload_size)` bytes of the payload, so
    /// `local.len() == payload_size` when the payload fits in the page and
    /// `local.len() < payload_size` when it does not.
    pub local: Vec<u8>,
    /// The first overflow page. Rule: 0 exactly when `local.len() == payload_size`;
    /// not 0 when the payload is larger than `local`.
    pub overflow: u32,
}

/// The decoded content of one index B-tree page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IndexPage {
    Leaf(Vec<IndexCell>),
    Interior {
        cells: Vec<IndexCell>,
        /// The child for the keys larger than every entry.
        right_child: u32,
    },
}

/// The number of bytes of a payload of `payload` bytes that stay in an index
/// page. The limits of an index differ from the limits of a table.
pub fn index_local_payload_size(usable: usize, payload: usize) -> usize {
    let max_local = (usable - 12) * 64 / 255 - 23;
    if payload <= max_local {
        return payload;
    }
    let min_local = (usable - 12) * 32 / 255 - 23;
    let k = min_local + (payload - min_local) % (usable - 4);
    if k <= max_local {
        k
    } else {
        min_local
    }
}

impl IndexPage {
    /// Decode page `number` from its bytes. `usable` is the usable size of a
    /// page.
    pub fn parse(page: &[u8], number: u32, usable: usize) -> Result<IndexPage> {
        let corrupt = |m: &str| Error::Corrupt(format!("page {number}: {m}"));
        let at = page_header_offset(number);
        let kind = page[at];
        let header_size = match kind {
            LEAF => 8,
            INTERIOR => 12,
            TABLE_LEAF | TABLE_INTERIOR => {
                return Err(corrupt("a table page where an index page must be"))
            }
            other => return Err(corrupt(&format!("invalid page type {other}"))),
        };
        let interior = kind == INTERIOR;
        let count = be16(page, at + 3);
        let pointers = at + header_size;
        let content = pointers + 2 * count;
        if content > usable {
            return Err(corrupt("the cell pointer array goes past the end"));
        }
        let mut cells = Vec::new();
        for i in 0..count {
            let offset = be16(page, pointers + 2 * i);
            if offset < content || offset >= usable {
                return Err(corrupt("a cell pointer is outside the page"));
            }
            cells.push(IndexCell::parse(
                &page[offset..usable],
                usable,
                interior,
                &corrupt,
            )?);
        }
        if interior {
            Ok(IndexPage::Interior {
                cells,
                right_child: be32(page, at + 8),
            })
        } else {
            Ok(IndexPage::Leaf(cells))
        }
    }

    /// The bytes of each cell.
    pub(super) fn cell_bytes(&self) -> Vec<Vec<u8>> {
        let (cells, interior) = match self {
            IndexPage::Leaf(cells) => (cells, false),
            IndexPage::Interior { cells, .. } => (cells, true),
        };
        cells
            .iter()
            .map(|cell| {
                let mut bytes = Vec::new();
                cell.write(interior, &mut bytes);
                // A leaf cell has 4 bytes or more: it can become a free block.
                if !interior {
                    bytes.resize(bytes.len().max(4), 0);
                }
                bytes
            })
            .collect()
    }

    /// The bytes of the page header, the cell pointers and the cells.
    pub fn encoded_size(&self) -> usize {
        let header = match self {
            IndexPage::Leaf(_) => 8,
            IndexPage::Interior { .. } => 12,
        };
        header + self.cell_bytes().iter().map(|c| c.len() + 2).sum::<usize>()
    }

    /// Encode the content as page `number`. The cells are packed at the end
    /// of the usable area. On page 1 the first 100 bytes stay zero.
    ///
    /// Returns `None` when the content does not fit in one page.
    pub fn encode(&self, number: u32, page_size: usize, usable: usize) -> Option<Vec<u8>> {
        let at = page_header_offset(number);
        if at + self.encoded_size() > usable {
            return None;
        }
        let cells = self.cell_bytes();
        let mut page = vec![0u8; page_size];
        let (kind, header_size) = match self {
            IndexPage::Leaf(_) => (LEAF, 8),
            IndexPage::Interior { right_child, .. } => {
                page[at + 8..at + 12].copy_from_slice(&right_child.to_be_bytes());
                (INTERIOR, 12)
            }
        };
        page[at] = kind;
        page[at + 3..at + 5].copy_from_slice(&(cells.len() as u16).to_be_bytes());
        let mut end = usable;
        for (i, cell) in cells.iter().enumerate() {
            end -= cell.len();
            page[end..end + cell.len()].copy_from_slice(cell);
            let pointer = at + header_size + 2 * i;
            page[pointer..pointer + 2].copy_from_slice(&(end as u16).to_be_bytes());
        }
        // The value 0 means 65536.
        page[at + 5..at + 7].copy_from_slice(&(end as u16).to_be_bytes());
        Some(page)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cell(left_child: u32, payload: &[u8]) -> IndexCell {
        IndexCell {
            left_child,
            payload_size: payload.len(),
            local: payload.to_vec(),
            overflow: 0,
        }
    }

    fn sample_leaf() -> IndexPage {
        IndexPage::Leaf(vec![cell(0, b"one"), cell(0, b""), cell(0, &[7u8; 200])])
    }

    fn sample_interior() -> IndexPage {
        IndexPage::Interior {
            cells: vec![cell(2, b"k"), cell(3, b"k")],
            right_child: 9,
        }
    }

    fn error(page: &[u8], number: u32) -> String {
        IndexPage::parse(page, number, 512).unwrap_err().to_string()
    }

    #[test]
    fn index_local_payload_size_follows_the_format_rule() {
        // Usable size 4096: max local 1002, min local 489.
        assert_eq!(index_local_payload_size(4096, 0), 0);
        assert_eq!(index_local_payload_size(4096, 1002), 1002);
        assert_eq!(index_local_payload_size(4096, 1003), 489);
        assert_eq!(index_local_payload_size(4096, 10000), 489);
        // Usable size 512: max local 102, min local 39.
        assert_eq!(index_local_payload_size(512, 102), 102);
        assert_eq!(index_local_payload_size(512, 103), 39);
        assert_eq!(index_local_payload_size(512, 600), 92);
        assert_eq!(index_local_payload_size(512, 1000), 39);
    }

    #[test]
    fn a_page_survives_a_round_trip() {
        for page in [
            sample_leaf(),
            sample_interior(),
            IndexPage::Leaf(Vec::new()),
        ] {
            for number in [1, 2] {
                let bytes = page.encode(number, 1024, 1000).unwrap();
                assert_eq!(bytes.len(), 1024);
                let parsed = IndexPage::parse(&bytes, number, 1000).unwrap();
                assert_eq!(parsed, page);
                // Parsing and encoding again give the same bytes.
                assert_eq!(parsed.encode(number, 1024, 1000).unwrap(), bytes);
                if number == 1 {
                    assert_eq!(bytes[..100], [0u8; 100]);
                }
                assert_eq!(bytes[1000..], [0u8; 24]);
            }
        }
    }

    #[test]
    fn a_cell_with_an_overflow_pointer_survives_a_round_trip() {
        let local = index_local_payload_size(512, 2000);
        let overflow_cell = IndexCell {
            left_child: 0,
            payload_size: 2000,
            local: vec![9u8; local],
            overflow: 77,
        };
        let leaf = IndexPage::Leaf(vec![overflow_cell.clone()]);
        let bytes = leaf.encode(2, 512, 512).unwrap();
        assert_eq!(IndexPage::parse(&bytes, 2, 512).unwrap(), leaf);

        let interior = IndexPage::Interior {
            cells: vec![IndexCell {
                left_child: 4,
                ..overflow_cell
            }],
            right_child: 5,
        };
        let bytes = interior.encode(2, 512, 512).unwrap();
        assert_eq!(IndexPage::parse(&bytes, 2, 512).unwrap(), interior);
    }

    #[test]
    fn the_encoded_size_decides_what_fits() {
        let page = IndexPage::Leaf(vec![cell(0, &[1u8; 100])]);
        // 8 header + 2 pointer + 1 size varint + 100 payload. No rowid.
        assert_eq!(page.encoded_size(), 111);
        assert!(page.encode(2, 512, 111).is_some());
        assert!(page.encode(2, 512, 110).is_none());
        // An empty payload uses 4 bytes, the smallest cell.
        let empty = IndexPage::Leaf(vec![cell(0, b"")]);
        assert_eq!(empty.encoded_size(), 8 + 2 + 4);
        // Each interior cell: 4 child bytes, 1 size byte, 1 payload byte.
        assert_eq!(
            sample_interior().encoded_size(),
            12 + (2 + 4 + 1 + 1) + (2 + 4 + 1 + 1)
        );
    }

    #[test]
    fn a_page_that_is_not_an_index_page_is_corrupt() {
        let mut page = sample_leaf().encode(2, 512, 512).unwrap();
        for kind in [0x0d, 0x05] {
            page[0] = kind;
            assert!(error(&page, 2).contains("table page"));
        }
        page[0] = 0;
        assert!(error(&page, 2).contains("page 2: invalid page type 0"));
    }

    #[test]
    fn a_cell_pointer_outside_the_page_is_corrupt() {
        let good = sample_leaf().encode(2, 512, 512).unwrap();
        // Into the page header.
        let mut page = good.clone();
        page[8..10].copy_from_slice(&4u16.to_be_bytes());
        assert!(error(&page, 2).contains("cell pointer is outside"));
        // Past the usable area.
        let mut page = good.clone();
        page[8..10].copy_from_slice(&512u16.to_be_bytes());
        assert!(error(&page, 2).contains("cell pointer is outside"));
        // More cells than the page can hold.
        let mut page = good;
        page[3..5].copy_from_slice(&300u16.to_be_bytes());
        assert!(error(&page, 2).contains("cell pointer array"));
    }

    #[test]
    fn a_cell_that_goes_past_the_end_is_corrupt() {
        // A leaf cell that claims 100 payload bytes, 3 bytes before the end.
        let mut page = IndexPage::Leaf(vec![cell(0, b"x")])
            .encode(2, 512, 512)
            .unwrap();
        page[8..10].copy_from_slice(&509u16.to_be_bytes());
        page[509..512].copy_from_slice(&[100, 1, 0]);
        assert!(error(&page, 2).contains("cell goes past the end"));
        // A payload of 500 bytes has 39 local bytes and a 4-byte pointer. The
        // pointer runs past the page.
        page[468..471].copy_from_slice(&[0x83, 0x74, 1]);
        page[8..10].copy_from_slice(&468u16.to_be_bytes());
        assert!(error(&page, 2).contains("cell goes past the end"));
        // A varint that is cut.
        page[8..10].copy_from_slice(&511u16.to_be_bytes());
        page[511] = 0x81;
        assert!(error(&page, 2).contains("varint ends early"));
        // A negative payload size.
        page[8..10].copy_from_slice(&500u16.to_be_bytes());
        page[500..510].copy_from_slice(&[0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 1]);
        assert!(error(&page, 2).contains("negative payload size"));
        // An interior cell that is cut.
        let mut page = sample_interior().encode(2, 512, 512).unwrap();
        page[12..14].copy_from_slice(&510u16.to_be_bytes());
        assert!(error(&page, 2).contains("cell goes past the end"));
        page[12..14].copy_from_slice(&508u16.to_be_bytes());
        assert!(error(&page, 2).contains("varint ends early"));
    }
}
