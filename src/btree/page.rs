//! One page of a table B-tree: its cells, as values and as bytes.

use crate::error::{Error, Result};
use crate::format::{read_varint, write_varint, HEADER_SIZE};

const LEAF: u8 = 0x0d;
const INTERIOR: u8 = 0x05;

/// One row in a leaf page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LeafCell {
    /// The rowid of the row.
    pub rowid: i64,
    /// The size of the whole payload, with the part in overflow pages.
    pub payload_size: usize,
    /// The part of the payload that is in the leaf page.
    pub local: Vec<u8>,
    /// The first overflow page, or 0 when the whole payload is local.
    pub overflow: u32,
}

/// One child pointer in an interior page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InteriorCell {
    /// The child page. All its rowids are less than or equal to `key`.
    pub left_child: u32,
    /// The largest rowid in the child.
    pub key: i64,
}

/// The decoded content of one table B-tree page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TablePage {
    Leaf(Vec<LeafCell>),
    Interior {
        cells: Vec<InteriorCell>,
        /// The child for the rowids larger than every key.
        right_child: u32,
    },
}

/// The number of bytes of a payload of `payload` bytes that stay in the leaf.
pub fn local_payload_size(usable: usize, payload: usize) -> usize {
    let max_local = usable - 35;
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

/// The offset of the B-tree page header: 100 on page 1, after the database header.
pub fn page_header_offset(number: u32) -> usize {
    if number == 1 {
        HEADER_SIZE
    } else {
        0
    }
}

fn be16(bytes: &[u8], at: usize) -> usize {
    usize::from(u16::from_be_bytes([bytes[at], bytes[at + 1]]))
}

fn be32(bytes: &[u8], at: usize) -> u32 {
    u32::from_be_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
}

impl LeafCell {
    fn parse(bytes: &[u8], usable: usize, corrupt: &dyn Fn(&str) -> Error) -> Result<LeafCell> {
        let (payload_size, n1) = read_varint(bytes)?;
        let (rowid, n2) = read_varint(&bytes[n1..])?;
        let payload_size =
            usize::try_from(payload_size).map_err(|_| corrupt("a negative payload size"))?;
        let local_size = local_payload_size(usable, payload_size);
        let start = n1 + n2;
        let local = bytes
            .get(start..start + local_size)
            .ok_or_else(|| corrupt("a cell goes past the end of the page"))?;
        let overflow = if local_size < payload_size {
            let pointer = bytes
                .get(start + local_size..start + local_size + 4)
                .ok_or_else(|| corrupt("a cell goes past the end of the page"))?;
            be32(pointer, 0)
        } else {
            0
        };
        Ok(LeafCell {
            rowid,
            payload_size,
            local: local.to_vec(),
            overflow,
        })
    }

    fn write(&self, out: &mut Vec<u8>) {
        write_varint(self.payload_size as i64, out);
        write_varint(self.rowid, out);
        out.extend_from_slice(&self.local);
        if self.local.len() < self.payload_size {
            out.extend_from_slice(&self.overflow.to_be_bytes());
        }
    }
}

impl InteriorCell {
    fn write(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.left_child.to_be_bytes());
        write_varint(self.key, out);
    }
}

impl TablePage {
    /// Decode page `number` from its bytes. `usable` is the usable size of a
    /// page.
    pub fn parse(page: &[u8], number: u32, usable: usize) -> Result<TablePage> {
        let corrupt = |m: &str| Error::Corrupt(format!("page {number}: {m}"));
        let at = page_header_offset(number);
        let kind = page[at];
        let header_size = match kind {
            LEAF => 8,
            INTERIOR => 12,
            0x02 | 0x0a => return Err(corrupt("an index page where a table page must be")),
            other => return Err(corrupt(&format!("invalid page type {other}"))),
        };
        let count = be16(page, at + 3);
        let pointers = at + header_size;
        let content = pointers + 2 * count;
        if content > usable {
            return Err(corrupt("the cell pointer array goes past the end"));
        }
        let mut leaf = Vec::new();
        let mut interior = Vec::new();
        for i in 0..count {
            let offset = be16(page, pointers + 2 * i);
            if offset < content || offset >= usable {
                return Err(corrupt("a cell pointer is outside the page"));
            }
            let bytes = &page[offset..usable];
            if kind == LEAF {
                leaf.push(LeafCell::parse(bytes, usable, &corrupt)?);
            } else {
                let child = bytes
                    .get(..4)
                    .ok_or_else(|| corrupt("a cell goes past the end of the page"))?;
                let (key, _) = read_varint(&bytes[4..])?;
                interior.push(InteriorCell {
                    left_child: be32(child, 0),
                    key,
                });
            }
        }
        if kind == LEAF {
            Ok(TablePage::Leaf(leaf))
        } else {
            Ok(TablePage::Interior {
                cells: interior,
                right_child: be32(page, at + 8),
            })
        }
    }

    /// The bytes of each cell.
    pub(super) fn cell_bytes(&self) -> Vec<Vec<u8>> {
        let mut out = Vec::new();
        match self {
            TablePage::Leaf(cells) => {
                for cell in cells {
                    let mut bytes = Vec::new();
                    cell.write(&mut bytes);
                    // A cell has 4 bytes or more: it can become a free block.
                    bytes.resize(bytes.len().max(4), 0);
                    out.push(bytes);
                }
            }
            TablePage::Interior { cells, .. } => {
                for cell in cells {
                    let mut bytes = Vec::new();
                    cell.write(&mut bytes);
                    out.push(bytes);
                }
            }
        }
        out
    }

    /// The bytes of the page header, the cell pointers and the cells.
    pub fn encoded_size(&self) -> usize {
        let header = match self {
            TablePage::Leaf(_) => 8,
            TablePage::Interior { .. } => 12,
        };
        let cells = self.cell_bytes();
        header + cells.iter().map(|c| c.len() + 2).sum::<usize>()
    }

    /// Encode the content as page `number`. The cells are packed at the end
    /// of the usable area, with no free block. On page 1 the first 100 bytes
    /// stay zero: the caller puts the database header there.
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
            TablePage::Leaf(_) => (LEAF, 8),
            TablePage::Interior { right_child, .. } => {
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

    fn leaf_cell(rowid: i64, payload: &[u8]) -> LeafCell {
        LeafCell {
            rowid,
            payload_size: payload.len(),
            local: payload.to_vec(),
            overflow: 0,
        }
    }

    fn sample_leaf() -> TablePage {
        TablePage::Leaf(vec![
            leaf_cell(1, b"one"),
            leaf_cell(2, b""),
            leaf_cell(-5, b"minus five"),
            leaf_cell(i64::MAX, &[7u8; 300]),
        ])
    }

    fn sample_interior() -> TablePage {
        TablePage::Interior {
            cells: vec![
                InteriorCell {
                    left_child: 2,
                    key: 10,
                },
                InteriorCell {
                    left_child: 3,
                    key: 1 << 40,
                },
            ],
            right_child: 9,
        }
    }

    #[test]
    fn local_payload_size_follows_the_format_rule() {
        // Usable size 4096: X = 4061, M = 489.
        assert_eq!(local_payload_size(4096, 0), 0);
        assert_eq!(local_payload_size(4096, 4061), 4061);
        // K = 489 + (4062 - 489) % 4092 = 4062, larger than X.
        assert_eq!(local_payload_size(4096, 4062), 489);
        // K = 489 + (10000 - 489) % 4092 = 489 + 1327.
        assert_eq!(local_payload_size(4096, 10000), 1816);
        // Usable size 512: X = 477, M = 39.
        assert_eq!(local_payload_size(512, 477), 477);
        assert_eq!(local_payload_size(512, 478), 39);
        assert_eq!(local_payload_size(512, 1000), 39);
        // K = 39 + (600 - 39) % 508 = 92.
        assert_eq!(local_payload_size(512, 600), 92);
    }

    #[test]
    fn a_page_survives_a_round_trip() {
        for page in [
            sample_leaf(),
            sample_interior(),
            TablePage::Leaf(Vec::new()),
        ] {
            for number in [1, 2] {
                let bytes = page.encode(number, 1024, 1000).unwrap();
                assert_eq!(bytes.len(), 1024);
                assert_eq!(TablePage::parse(&bytes, number, 1000).unwrap(), page);
                if number == 1 {
                    assert_eq!(bytes[..100], [0u8; 100]);
                }
                assert_eq!(bytes[1000..], [0u8; 24]);
            }
        }
    }

    #[test]
    fn a_cell_with_an_overflow_pointer_survives_a_round_trip() {
        let local = local_payload_size(512, 2000);
        let page = TablePage::Leaf(vec![LeafCell {
            rowid: 3,
            payload_size: 2000,
            local: vec![9u8; local],
            overflow: 77,
        }]);
        let bytes = page.encode(2, 512, 512).unwrap();
        assert_eq!(TablePage::parse(&bytes, 2, 512).unwrap(), page);
    }

    #[test]
    fn the_encoded_size_decides_what_fits() {
        let page = TablePage::Leaf(vec![leaf_cell(1, &[1u8; 100])]);
        // 8 header + 2 pointer + 1 size + 1 rowid + 100 payload.
        assert_eq!(page.encoded_size(), 112);
        assert!(page.encode(2, 512, 112).is_some());
        assert!(page.encode(2, 512, 111).is_none());
        assert!(page.encode(1, 512, 211).is_none());
        assert!(page.encode(1, 512, 212).is_some());
        // An empty row uses 4 bytes, the smallest cell.
        let empty = TablePage::Leaf(vec![leaf_cell(1, b"")]);
        assert_eq!(empty.encoded_size(), 8 + 2 + 4);
        assert_eq!(sample_interior().encoded_size(), 12 + (2 + 5) + (2 + 10));
    }

    fn error(page: &[u8], number: u32) -> String {
        TablePage::parse(page, number, 512).unwrap_err().to_string()
    }

    #[test]
    fn a_page_that_is_not_a_table_page_is_corrupt() {
        let mut page = sample_leaf().encode(2, 512, 512).unwrap();
        for kind in [0x02, 0x0a] {
            page[0] = kind;
            assert!(error(&page, 2).contains("index page"));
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
        let mut page = TablePage::Leaf(vec![leaf_cell(1, b"x")])
            .encode(2, 512, 512)
            .unwrap();
        page[8..10].copy_from_slice(&509u16.to_be_bytes());
        page[509..512].copy_from_slice(&[100, 1, 0]);
        assert!(error(&page, 2).contains("cell goes past the end"));
        // A payload of 500 bytes has 39 local bytes. The cell ends 2 bytes
        // before its overflow pointer does.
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
