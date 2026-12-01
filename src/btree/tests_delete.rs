use super::delete::delete_row;
use super::insert::{insert_row, max_rowid};
use super::page::{local_payload_size, InteriorCell, LeafCell, TablePage};
use super::TableCursor;
use crate::error::Error;
use crate::format::Header;
use crate::storage::{MemStorage, Pager};

const SIZE: usize = 512;

/// A database with an empty page 1 and the pages `pages` after it.
fn pager(pages: Vec<TablePage>) -> Pager {
    let header = Header::new(SIZE as u32, pages.len() as u32 + 1);
    let mut bytes = TablePage::Leaf(Vec::new()).encode(1, SIZE, SIZE).unwrap();
    bytes[..100].copy_from_slice(&header.to_bytes());
    for (index, page) in pages.iter().enumerate() {
        bytes.extend(page.encode(index as u32 + 2, SIZE, SIZE).unwrap());
    }
    Pager::from_storage(Box::new(MemStorage::new(bytes))).unwrap()
}

fn rowids(pager: &mut Pager, root: u32) -> Vec<i64> {
    let mut cursor = TableCursor::new(root);
    let mut rowids = Vec::new();
    while let Some((rowid, _)) = cursor.next_row(pager).unwrap() {
        rowids.push(rowid);
    }
    rowids
}

/// A table of 600 rows on 3 levels. Each 50th row has overflow pages.
fn filled() -> Pager {
    let mut pager = pager(vec![TablePage::Leaf(Vec::new())]);
    for rowid in 1..=600i64 {
        let size = if rowid % 50 == 0 { 1500 } else { 40 };
        assert!(insert_row(&mut pager, 2, rowid, &vec![rowid as u8; size]).unwrap());
    }
    pager.commit().unwrap();
    pager
}

#[test]
fn rows_go_away_and_the_other_rows_stay() {
    let mut pager = filled();
    assert!(!delete_row(&mut pager, 2, 0).unwrap());
    assert!(!delete_row(&mut pager, 2, 601).unwrap());
    // Each third row, in an order that is not sorted.
    let mut want: Vec<i64> = (1..=600).collect();
    for step in 0..200i64 {
        let rowid = step * 77 % 200 * 3 + 1;
        assert!(delete_row(&mut pager, 2, rowid).unwrap(), "{rowid}");
        assert!(!delete_row(&mut pager, 2, rowid).unwrap(), "{rowid}");
        want.retain(|other| *other != rowid);
    }
    assert_eq!(rowids(&mut pager, 2), want);
    // The rows at the two ends: leaf pages become empty.
    for rowid in (1..=150).chain(400..=600) {
        let was_there = want.contains(&rowid);
        assert_eq!(delete_row(&mut pager, 2, rowid).unwrap(), was_there);
        want.retain(|other| *other != rowid);
    }
    assert_eq!(rowids(&mut pager, 2), want);
    assert_eq!(max_rowid(&mut pager, 2).unwrap(), want.last().copied());
    pager.commit().unwrap();
    assert_eq!(rowids(&mut pager, 2), want);
    // A new row goes in after the removals.
    assert!(insert_row(&mut pager, 2, 1000, &[1; 30]).unwrap());
    assert_eq!(max_rowid(&mut pager, 2).unwrap(), Some(1000));
}

#[test]
fn a_table_without_rows_gives_its_pages_back() {
    let mut pager = filled();
    let pages = pager.page_count();
    for rowid in 1..=600 {
        assert!(delete_row(&mut pager, 2, rowid).unwrap());
    }
    assert_eq!(rowids(&mut pager, 2), []);
    assert_eq!(max_rowid(&mut pager, 2).unwrap(), None);
    // The root page stays, as a leaf page. All other pages are free.
    let root = pager.read_page(2).unwrap();
    assert_eq!(
        TablePage::parse(&root, 2, SIZE).unwrap(),
        TablePage::Leaf(Vec::new())
    );
    assert_eq!(pager.page_count(), pages);
    assert_eq!(pager.header().freelist_pages, pages - 2);
    // The table uses the free pages again.
    for rowid in 1..=300i64 {
        assert!(insert_row(&mut pager, 2, rowid, &[rowid as u8; 40]).unwrap());
    }
    assert_eq!(pager.page_count(), pages);
    assert_eq!(rowids(&mut pager, 2).len(), 300);
}

#[test]
fn a_cycle_of_pages_is_corrupt() {
    let cycle = TablePage::Interior {
        cells: vec![InteriorCell {
            left_child: 2,
            key: 5,
        }],
        right_child: 2,
    };
    let mut pager = pager(vec![cycle]);
    let result = delete_row(&mut pager, 2, 1);
    assert!(matches!(result, Err(Error::Corrupt(_))));
}

#[test]
fn a_payload_that_is_larger_than_the_database_is_corrupt() {
    let payload_size = 1 << 40;
    let cell = LeafCell {
        rowid: 1,
        payload_size,
        local: vec![0; local_payload_size(SIZE, payload_size)],
        overflow: 3,
    };
    let mut pager = pager(vec![TablePage::Leaf(vec![cell])]);
    let result = delete_row(&mut pager, 2, 1);
    assert!(matches!(result, Err(Error::Corrupt(_))));
}

#[test]
fn free_table_tree_frees_each_page() {
    use super::table_free::free_table_tree;

    let leaf = |rowid| {
        TablePage::Leaf(vec![LeafCell {
            rowid,
            payload_size: 1,
            local: vec![rowid as u8],
            overflow: 0,
        }])
    };
    let mut pager = pager(vec![
        TablePage::Interior {
            cells: vec![InteriorCell {
                left_child: 3,
                key: 1,
            }],
            right_child: 4,
        },
        leaf(1),
        leaf(2),
    ]);
    let before = pager.header().freelist_pages;
    free_table_tree(&mut pager, 2).unwrap();
    assert_eq!(pager.header().freelist_pages - before, 3);
}

#[test]
fn free_table_tree_stops_at_a_loop() {
    use super::table_free::free_table_tree;

    let mut pager = pager(vec![TablePage::Interior {
        cells: Vec::new(),
        right_child: 2,
    }]);
    let err = free_table_tree(&mut pager, 2).unwrap_err();
    assert!(matches!(err, Error::Corrupt(_)), "{err}");
}

#[test]
fn free_table_tree_frees_the_overflow_pages_of_a_cell() {
    use super::table_free::free_table_tree;

    // Page 2 holds one cell whose payload is on page 3 (a page of zeros, the
    // end of its chain).
    // The local part of a payload this big is the one that the page keeps;
    // the rest is on the overflow page.
    let local = local_payload_size(SIZE, SIZE);
    let cell = LeafCell {
        rowid: 1,
        payload_size: SIZE,
        local: vec![0; local],
        overflow: 3,
    };
    let header = Header::new(SIZE as u32, 3);
    let mut bytes = TablePage::Leaf(Vec::new()).encode(1, SIZE, SIZE).unwrap();
    bytes[..100].copy_from_slice(&header.to_bytes());
    bytes.extend(TablePage::Leaf(vec![cell]).encode(2, SIZE, SIZE).unwrap());
    bytes.extend(vec![0u8; SIZE]);
    let mut pager = Pager::from_storage(Box::new(MemStorage::new(bytes))).unwrap();
    free_table_tree(&mut pager, 2).unwrap();
    assert_eq!(pager.header().freelist_pages, 2);
}

#[test]
fn a_visit_past_the_pages_of_the_file_is_a_loop() {
    use super::table_free::count_visit;

    let mut visited = 0;
    assert!(count_visit(2, &mut visited, 2).is_ok());
    assert!(count_visit(2, &mut visited, 2).is_ok());
    let err = count_visit(2, &mut visited, 2).unwrap_err();
    assert!(matches!(err, Error::Corrupt(_)), "{err}");
}

/// A table of 600 small rows, with no overflow pages.
fn small() -> Pager {
    let mut pager = pager(vec![TablePage::Leaf(Vec::new())]);
    for rowid in 1..=600i64 {
        assert!(insert_row(&mut pager, 2, rowid, &[rowid as u8; 40]).unwrap());
    }
    pager.commit().unwrap();
    pager
}

/// The pages in use: the page count without the free pages.
fn in_use(pager: &Pager) -> u32 {
    pager.page_count() - pager.header().freelist_pages
}

/// True when the page `number` is a leaf with `count` cells.
fn is_leaf_with(pager: &mut Pager, number: u32, count: usize) -> bool {
    let page = TablePage::parse(&pager.read_page(number).unwrap(), number, SIZE);
    matches!(page, Ok(TablePage::Leaf(cells)) if cells.len() == count)
}

/// A database whose table has its root on page 1, then the pages `pages`.
fn pager_with_root_on_page_one(root: TablePage, pages: Vec<TablePage>) -> Pager {
    let header = Header::new(SIZE as u32, pages.len() as u32 + 1);
    let mut bytes = root.encode(1, SIZE, SIZE).unwrap();
    bytes[..100].copy_from_slice(&header.to_bytes());
    for (index, page) in pages.iter().enumerate() {
        bytes.extend(page.encode(index as u32 + 2, SIZE, SIZE).unwrap());
    }
    Pager::from_storage(Box::new(MemStorage::new(bytes))).unwrap()
}

/// A leaf with the rows of `rowids`, each with a 105-byte payload.
fn leaf_of(rowids: std::ops::RangeInclusive<i64>) -> TablePage {
    TablePage::Leaf(
        rowids
            .map(|rowid| LeafCell {
                rowid,
                payload_size: 105,
                local: vec![rowid as u8; 105],
                overflow: 0,
            })
            .collect(),
    )
}

#[test]
fn a_big_delete_merges_pages() {
    let mut pager = small();
    let before = in_use(&pager);
    // 7 and 600 have no common factor: each rowid comes once.
    for i in 0..600i64 {
        let rowid = (i * 7) % 600 + 1;
        if rowid % 10 != 0 {
            assert!(delete_row(&mut pager, 2, rowid).unwrap());
        }
    }
    assert_eq!(
        rowids(&mut pager, 2),
        (1..=60).map(|i| i * 10).collect::<Vec<i64>>()
    );
    assert!(in_use(&pager) * 3 < before);
}

/// A delete in rowid order. Each leaf holds 4 rows of this size. The leaves
/// that lose every row are freed, and a leaf that keeps one row is merged
/// with its left neighbour when its right neighbour does not fit. Measured:
/// 517 pages in use before, 55 after.
#[test]
fn a_delete_in_rowid_order_merges_pages() {
    let mut pager = pager(vec![TablePage::Leaf(Vec::new())]);
    for rowid in 1..=2000i64 {
        assert!(insert_row(&mut pager, 2, rowid, &[rowid as u8; 105]).unwrap());
    }
    pager.commit().unwrap();
    let before = in_use(&pager);
    for rowid in 1..=2000i64 {
        if rowid % 10 != 0 {
            assert!(delete_row(&mut pager, 2, rowid).unwrap());
        }
    }
    let want: Vec<i64> = (1..=200).map(|i| i * 10).collect();
    assert_eq!(rowids(&mut pager, 2), want);
    assert!(in_use(&pager) * 3 < before);
}

#[test]
fn every_delete_keeps_the_tree_in_order() {
    let mut pager = small();
    let mut want: Vec<i64> = (1..=600).collect();
    for i in 0..600i64 {
        let rowid = (i * 13) % 600 + 1;
        assert!(delete_row(&mut pager, 2, rowid).unwrap(), "{rowid}");
        want.retain(|other| *other != rowid);
        assert_eq!(rowids(&mut pager, 2), want, "after {rowid}");
        assert_eq!(max_rowid(&mut pager, 2).unwrap(), want.last().copied());
        if i == 300 {
            pager.commit().unwrap();
        }
    }
}

#[test]
fn the_root_takes_the_last_children() {
    let mut pager = small();
    for rowid in 6..=600 {
        assert!(delete_row(&mut pager, 2, rowid).unwrap());
    }
    assert_eq!(rowids(&mut pager, 2), vec![1, 2, 3, 4, 5]);
    assert!(is_leaf_with(&mut pager, 2, 5));
    assert_eq!(in_use(&pager), 2, "page 1 and the root");
}

#[test]
fn a_table_without_rows_keeps_its_root() {
    let mut pager = small();
    for i in 0..600i64 {
        assert!(delete_row(&mut pager, 2, (i * 13) % 600 + 1).unwrap());
    }
    assert!(is_leaf_with(&mut pager, 2, 0));
    assert_eq!(in_use(&pager), 2);
    assert_eq!(max_rowid(&mut pager, 2).unwrap(), None);
    assert!(insert_row(&mut pager, 2, 5, &[1; 30]).unwrap());
    assert_eq!(rowids(&mut pager, 2), vec![5]);
}

#[test]
fn pages_that_do_not_fit_together_stay() {
    let cell = |rowid: i64| LeafCell {
        rowid,
        payload_size: 25,
        local: vec![rowid as u8; 25],
        overflow: 0,
    };
    let root = TablePage::Interior {
        cells: vec![InteriorCell {
            left_child: 3,
            key: 4,
        }],
        right_child: 4,
    };
    let a = TablePage::Leaf((1..=4).map(cell).collect());
    let b = TablePage::Leaf((5..=19).map(cell).collect());
    let mut pager = pager(vec![root.clone(), a, b]);
    assert!(delete_row(&mut pager, 2, 1).unwrap());
    // Page 3 has 3 cells (95 bytes); 3 and 4 need 530 bytes together: no merge.
    assert_eq!(
        TablePage::parse(&pager.read_page(2).unwrap(), 2, SIZE).unwrap(),
        root
    );
    assert!(is_leaf_with(&mut pager, 3, 3));
    assert!(is_leaf_with(&mut pager, 4, 15));
    assert_eq!(pager.header().freelist_pages, 0);
}

#[test]
fn a_merge_of_interior_pages_is_valid() {
    let mut pager = filled();
    assert!(matches!(
        TablePage::parse(&pager.read_page(2).unwrap(), 2, SIZE),
        Ok(TablePage::Interior { .. })
    ));
    let before = in_use(&pager);
    for rowid in 101..=500 {
        assert!(delete_row(&mut pager, 2, rowid).unwrap());
    }
    let kept: Vec<i64> = (1..=100).chain(501..=600).collect();
    assert_eq!(rowids(&mut pager, 2), kept);
    assert!(in_use(&pager) < before);
}

#[test]
fn a_root_with_pages_of_two_kinds_is_corrupt() {
    let cell = |rowid: i64| LeafCell {
        rowid,
        payload_size: 25,
        local: vec![rowid as u8; 25],
        overflow: 0,
    };
    let root = TablePage::Interior {
        cells: vec![InteriorCell {
            left_child: 3,
            key: 4,
        }],
        right_child: 4,
    };
    let a = TablePage::Leaf((1..=2).map(cell).collect());
    let b = TablePage::Interior {
        cells: Vec::new(),
        right_child: 3,
    };
    let mut pager = pager(vec![root, a, b]);
    assert!(matches!(
        delete_row(&mut pager, 2, 1),
        Err(Error::Corrupt(_))
    ));
}

#[test]
fn a_page_with_neighbours_of_two_kinds_is_corrupt() {
    let cell = |rowid: i64| LeafCell {
        rowid,
        payload_size: 25,
        local: vec![rowid as u8; 25],
        overflow: 0,
    };
    let root = TablePage::Interior {
        cells: vec![
            InteriorCell {
                left_child: 3,
                key: 4,
            },
            InteriorCell {
                left_child: 4,
                key: 8,
            },
        ],
        right_child: 5,
    };
    let a = TablePage::Leaf((1..=2).map(cell).collect());
    let b = TablePage::Interior {
        cells: Vec::new(),
        right_child: 5,
    };
    let c = TablePage::Leaf(vec![cell(9), cell(10)]);
    let mut pager = pager(vec![root, a, b, c]);
    assert!(matches!(
        delete_row(&mut pager, 2, 1),
        Err(Error::Corrupt(_))
    ));
}

/// The root has two children. The right child loses every row: the root takes
/// the left child, the tree has one level less, and the two freed pages are
/// not in use. Until row 8 goes, the small right child does not fit with the
/// left one, so nothing merges.
#[test]
fn a_root_takes_its_last_child_when_the_right_child_empties() {
    let root = TablePage::Interior {
        cells: vec![InteriorCell {
            left_child: 3,
            key: 4,
        }],
        right_child: 4,
    };
    let mut pager = pager(vec![root, leaf_of(1..=4), leaf_of(5..=8)]);
    for rowid in 5..=8 {
        assert!(delete_row(&mut pager, 2, rowid).unwrap());
    }
    assert_eq!(rowids(&mut pager, 2), vec![1, 2, 3, 4]);
    assert!(is_leaf_with(&mut pager, 2, 4));
    assert_eq!(in_use(&pager), 2);
}

/// The schema table has its root on page 1, where the content area is 100
/// bytes smaller. The right child empties, and the left child (4 rows) fits
/// page 2 but not page 1: the root keeps its interior page, with the left
/// child as its only child.
#[test]
fn a_root_on_page_one_keeps_its_page_when_the_child_does_not_fit() {
    let root = TablePage::Interior {
        cells: vec![InteriorCell {
            left_child: 2,
            key: 4,
        }],
        right_child: 3,
    };
    let mut pager = pager_with_root_on_page_one(root, vec![leaf_of(1..=4), leaf_of(5..=8)]);
    for rowid in 5..=8 {
        assert!(delete_row(&mut pager, 1, rowid).unwrap());
    }
    assert_eq!(rowids(&mut pager, 1), vec![1, 2, 3, 4]);
    assert_eq!(in_use(&pager), 2);
}

/// A root without cells has one child. When that child loses its only row,
/// the root becomes an empty leaf and keeps its page number.
#[test]
fn a_root_with_one_child_that_empties_becomes_an_empty_leaf() {
    let root = TablePage::Interior {
        cells: Vec::new(),
        right_child: 3,
    };
    let mut pager = pager(vec![root, leaf_of(1..=1)]);
    assert!(delete_row(&mut pager, 2, 1).unwrap());
    assert!(is_leaf_with(&mut pager, 2, 0));
    assert_eq!(in_use(&pager), 2);
}
