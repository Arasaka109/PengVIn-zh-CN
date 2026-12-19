use cac_core::BaseTable;

#[test]
fn the_shipped_table_parses() {
    let t = BaseTable::from_tsv(include_str!("../../../data/catalog-basemesh.tsv")).expect("the shipped base table parses");
    assert!(!t.is_empty());
    assert_eq!((t.skipped(), t.duplicates()), (0, 0));
}
