//! The public State point-read surface an external crate can name.

use neha::id::Id;
use neha_record::state::{ColdAccess, ColdSnapshot, ColdStore, Lookup, ReadSet};

#[test]
fn an_external_crate_can_point_read_a_file() {
    let chat = Id::new();
    let file = Id::new();
    let unloaded = ColdStore::from_snapshot(ColdSnapshot::default(), ReadSet::default());
    assert!(matches!(unloaded.file_of(chat, file), Lookup::NotLoaded(_)));
    let loaded = ColdStore::from_snapshot(
        ColdSnapshot::default(),
        ReadSet::default().with_file(file, chat),
    );
    assert!(matches!(loaded.file_of(chat, file), Lookup::Absent));
}
