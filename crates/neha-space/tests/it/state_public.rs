//! The public State point-read surface an external crate can name.

use neha::id::Id;
use neha_space::state::State;

#[test]
fn an_external_crate_can_point_read_a_file() {
    let state = State::default();
    assert!(state.files.get(&(Id::new(), Id::new())).is_none());
}
