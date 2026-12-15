#![no_main]

use std::collections::BTreeMap;

use fbx_journal::{Checkpoint, Segment, Stop, walk};
use fbx_journal_fuzz::Plan;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|plan: Plan| {
    let journal = plan.write();
    for (key, (bytes, records)) in &journal.segments {
        assert_eq!(
            Segment::parse(key, bytes).as_ref(),
            Ok(records),
            "a stored segment of the writer's own records reads back as those records"
        );
    }
    let stored: BTreeMap<_, _> = journal
        .segments
        .iter()
        .map(|(key, (bytes, _))| (*key, bytes.clone()))
        .collect();
    let replay = walk(&stored, Checkpoint::before_launch(journal.first), None);
    assert_eq!(replay.stop, Stop::End, "a whole journal replays to its end");
    assert_eq!(
        replay.records, journal.records,
        "a replay returns every record written, in order"
    );
    assert_eq!(
        replay.end, journal.head,
        "a replay ends at the writer's head"
    );
    assert_eq!(
        replay.active,
        stored.keys().copied().collect::<Vec<_>>(),
        "every stored segment is on the active chain"
    );
    assert!(
        replay.unreached.is_empty(),
        "no stored segment is left unreached"
    );
    assert!(
        !replay.ambiguous,
        "one recovery per branch point is never ambiguous"
    );
});
