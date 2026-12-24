use hhh_core::watch::{SaveStage, Tracker};
use std::time::Instant;

#[derive(Default)]
pub(super) struct Sample {
    earlier_hint: usize,
    missed: [usize; 5],
    durations: [Vec<u128>; 5],
}

impl Sample {
    pub(super) fn record(&mut self, watcher: &mut Tracker, id: i64, start: Instant) {
        let t = watcher.take_save_timing().expect("live save timing");
        assert_eq!(t.id, id);
        // A hint can precede the bytes it ultimately samples. Its latency
        // cannot be attributed to this write. Keep counting the actual head.
        if t.received < start {
            assert!([t.received, t.observed, t.stable, t.analyzed, t.committed].is_sorted());
            self.earlier_hint += 1;
            return;
        }
        let stamps = [
            start,
            t.received,
            t.observed,
            t.stable,
            t.analyzed,
            t.committed,
        ];
        assert!(stamps.is_sorted());
        for (values, pair) in self.durations.iter_mut().zip(stamps.windows(2)) {
            values.push((pair[1] - pair[0]).as_micros());
        }
    }

    pub(super) fn missed(&mut self, stage: SaveStage) {
        self.missed[match stage {
            SaveStage::NoCurrentHint => 0,
            SaveStage::Waiting => 1,
            SaveStage::Checking => 2,
            SaveStage::Reading => 3,
            SaveStage::Held => 4,
        }] += 1;
    }

    pub(super) fn report(self, matched: usize) {
        assert_eq!(self.missed.iter().sum::<usize>() + matched, 39);
        let matched = matched - self.earlier_hint;
        eprintln!("AT04 matched with prior hint={}", self.earlier_hint);
        let p95 = self.durations.map(|mut values| {
            assert_eq!(values.len(), matched);
            values.sort_unstable();
            (matched * 95)
                .div_ceil(100)
                .checked_sub(1)
                .map(|i| values[i])
        });
        eprintln!(
            "AT04 missing [no_hint,waiting,checking,reading,held]={:?} p95_us [callback,first,verify,analysis,commit]={p95:?}",
            self.missed
        );
    }
}
