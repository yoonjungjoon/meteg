use meteg_core::EpochId;
use meteg_runtime::ports::CallTiming;

/// Observed peak of completed HTTP intervals within one daemon epoch.
/// Input is one record per call. Missing endpoints do not prove overlap.
pub fn peak_sent(epoch: &EpochId, calls: &[CallTiming]) -> usize {
    let mut edges = Vec::new();
    for call in calls {
        if let Some(span) = call.sent_interval(epoch)
            && !span.is_empty()
        {
            edges.push((span.start, true));
            edges.push((span.end, false));
        }
    }
    // A release sorts before a send at the same instant: [sent, ended).
    edges.sort_unstable();
    let (mut active, mut peak) = (0, 0);
    for (_, start) in edges {
        if start {
            active += 1;
            peak = peak.max(active);
        } else {
            active -= 1;
        }
    }
    peak
}

#[cfg(test)]
mod tests {
    use super::*;
    use meteg_core::U63;

    fn timing(epoch: &str, start: i64, end: Option<i64>) -> CallTiming {
        CallTiming {
            epoch_id: Some(epoch.into()),
            sent_ns: Some(U63::try_from(start).unwrap()),
            ended_ns: end.map(|n| U63::try_from(n).unwrap()),
            queued_ms: U63::try_from(0).unwrap(),
            not_before_ms: U63::try_from(0).unwrap(),
            headers_ns: None,
            intent_ms: None,
            first_token_ns: None,
            ended_ms: None,
        }
    }

    #[test]
    fn adjacent_intervals_and_unconfirmed_transmissions_do_not_inflate_peak() {
        let epoch = EpochId::from("e1");
        let mut calls = vec![timing("e1", 1, Some(5)); 16];
        calls.extend([
            timing("e1", 5, Some(6)),
            timing("e1", 3, Some(3)),
            timing("e1", 3, Some(2)),
            timing("e1", 2, None),
            timing("e2", 2, Some(4)),
        ]);
        assert_eq!(peak_sent(&epoch, &calls), 16);
        assert_eq!(peak_sent(&"e2".into(), &calls), 1);
        assert_eq!(peak_sent(&"e3".into(), &calls), 0);
        // Detect a real breach instead of clipping to the intended limit.
        calls.push(timing("e1", 4, Some(7)));
        assert_eq!(peak_sent(&epoch, &calls), 17);
    }
}
