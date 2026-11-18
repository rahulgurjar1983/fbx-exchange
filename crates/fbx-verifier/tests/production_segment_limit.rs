//! The writer and verifier must agree on the production segment body limit.

#[test]
fn production_segment_limits_match() {
    assert_eq!(
        fbx_io::JournalDb::default_segment_body_max(),
        fbx_budget::SEGMENT_BODY_MAX
    );
    assert_eq!(
        fbx_verifier::Config::default().segment_body_max,
        fbx_budget::SEGMENT_BODY_MAX
    );
}
