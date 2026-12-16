use hhh_core::probe::{Probe::*, probe};
use std::io::Write;
#[test]
fn no_editor_verified_by_container_alone() {
    for (ext, bytes, expected) in [
        ("prproj", b"<PremiereData>".as_slice(), Unconfirmed),
        ("prproj", b"<PremiereData version", Unconfirmed),
        ("prproj", b"\x1f\x8b\x08\0\0\0\0\0\0\0", Unconfirmed),
        ("prproj", b"\x1f\x8b\x08", Mismatch),
        ("clip", b"CSFCHUNK", Unconfirmed),
        ("ai", b"%PDF-1.7", Unconfirmed),
        ("clip", b"%PDF-1.7", Mismatch),
        ("ai", b"CSFCHUNK", Mismatch),
        ("prproj", b"PK\x03\x04", Mismatch),
    ] {
        let mut f = tempfile::tempfile().unwrap();
        f.write_all(bytes).unwrap();
        assert_eq!(probe(&f, ext), expected);
    }
}

#[test]
fn unrelated_gzip_and_truncated_containers_never_prove_authorship() {
    use flate2::{Compression, write::GzEncoder};
    let mut encoder = GzEncoder::new(Vec::new(), Compression::fast());
    encoder.write_all(b"unrelated synthetic text").unwrap();
    let bytes = encoder.finish().unwrap();
    for (ext, input, expected) in [
        ("prproj", bytes.as_slice(), Unconfirmed),
        ("prproj", &bytes[..bytes.len() - 8], Unconfirmed),
        ("prproj", &bytes[..9], Mismatch),
        ("prproj", b"<PremiereDatabase/>", Mismatch),
        ("clip", b"CSFCHUN", Mismatch),
        ("clip", &bytes, Mismatch),
        ("ai", b"%!PS-Adobe-3.0 EPSF-3.0", Unconfirmed),
        ("ai", b"%PDF", Mismatch),
        ("ai", &bytes, Mismatch),
    ] {
        let mut file = tempfile::tempfile().unwrap();
        file.write_all(input).unwrap();
        assert_eq!(probe(&file, ext), expected);
    }
}

use hhh_core::probe::Probe;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Host {
    Illustrator,
    ClipEx,
    Premiere,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Variant {
    PdfOn,
    PdfOff,
    Native,
    Compatible,
    Uxp,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Event {
    Edit,
    Cancelled,
    Failed,
    Detached,
    Saved,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Metric {
    Artboards(u32),
    PdfPages(u32),
    Layers(u32),
    Sequences(u32),
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Verdict {
    WrongAnswer,
    WrongDocument,
    NoSave,
    MissingHost,
    MissingRights,
    MissingReopen,
    SizeLimit,
    Timeout,
    VersionOnly,
    AdapterCandidate,
}
#[derive(Clone, Copy)]
struct Sample {
    host: Option<Host>,
    build: Option<u32>,
    supported_build: bool,
    variant: Variant,
    probe: Probe,
    expected: Probe,
    event: Event,
    // Ephemeral document and generation tokens, never emitted.
    opened: (u8, u8),
    saved: (u8, u8),
    reopened: Option<((u8, u8), Metric)>,
    truth: Metric,
    observed: Option<Metric>,
    may_read: bool,
    may_observe_save: bool,
    may_distribute: bool,
    timeout: bool,
}
#[derive(Debug, PartialEq, Eq)]
struct SampleResult {
    host: Option<Host>,
    build: Option<u32>,
    variant: Variant,
    probe: Probe,
    event: Event,
    verified: Verdict,
}

// A verdict concerns this single trial. Even AdapterCandidate cannot enable
// an adapter or certify a host when replaying synthetic evidence.
fn check_sample(c: Sample) -> SampleResult {
    use Host::*;
    use Metric::*;
    use Variant::*;
    use Verdict::*;
    let verified = if c.timeout {
        Timeout
    } else if c.probe == Limited {
        SizeLimit
    } else if c.host.is_none() || c.build.is_none_or(|n| n == 0) || !c.supported_build {
        MissingHost
    } else if c.event != Event::Saved {
        NoSave
    } else if c.opened != c.saved || c.reopened.is_some_and(|(token, _)| token != c.saved) {
        WrongDocument
    } else if c.probe != c.expected
        || !matches!(c.probe, Matched | Unconfirmed)
        || !matches!(
            (c.host, c.variant, c.truth),
            (Some(Illustrator), PdfOn | PdfOff, Artboards(1..))
                | (Some(ClipEx), Native | Compatible, Layers(1..))
                | (Some(Premiere), Uxp, Sequences(_))
        )
    {
        WrongAnswer
    } else if c.reopened.is_none() {
        MissingReopen
    } else if c.reopened.is_some_and(|(_, v)| v != c.truth)
        || c.observed.is_some_and(|v| v != c.truth)
    {
        WrongAnswer
    } else if c.observed.is_none() {
        VersionOnly
    } else if !(c.may_read && c.may_observe_save && c.may_distribute) {
        MissingRights
    } else {
        AdapterCandidate
    };
    SampleResult {
        host: c.host,
        build: c.build,
        variant: c.variant,
        probe: c.probe,
        event: c.event,
        verified,
    }
}

#[test]
fn check_sample_synthetic_replay() {
    use Host::*;
    use Metric::*;
    use Variant::*;
    use Verdict::*;
    for (host, variant, truth, input, ext) in [
        (
            Illustrator,
            PdfOn,
            Artboards(2),
            b"%PDF-1.7".as_slice(),
            "ai",
        ),
        (Illustrator, PdfOff, Artboards(1), b"%!PS-Adobe-3.0", "ai"),
        (ClipEx, Native, Layers(1), b"CSFCHUNK", "clip"),
        (ClipEx, Compatible, Layers(2), b"CSFCHUNK", "clip"),
        (Premiere, Uxp, Sequences(1), b"<PremiereData>", "prproj"),
    ] {
        let mut file = tempfile::tempfile().unwrap();
        file.write_all(input).unwrap();
        let c = Sample {
            host: Some(host),
            build: Some(1),
            supported_build: true,
            variant,
            probe: probe(&file, ext),
            expected: Unconfirmed,
            event: Event::Saved,
            opened: (1, 1),
            saved: (1, 1),
            reopened: Some(((1, 1), truth)),
            truth,
            observed: Some(truth),
            may_read: true,
            may_observe_save: true,
            may_distribute: true,
            timeout: false,
        };
        let wrong = match truth {
            Artboards(_) => Artboards(3),
            Layers(_) => Layers(3),
            Sequences(_) => Sequences(3),
            PdfPages(_) => unreachable!(),
        };
        let mut candidates = 0;
        for event in [
            Event::Edit,
            Event::Cancelled,
            Event::Failed,
            Event::Saved,
            Event::Detached,
        ] {
            let result = check_sample(Sample { event, ..c });
            assert_eq!(
                result.verified,
                if event == Event::Saved {
                    AdapterCandidate
                } else {
                    NoSave
                }
            );
            candidates += usize::from(result.verified == AdapterCandidate);
        }
        assert_eq!(candidates, 1);
        macro_rules! expect {
            ($reason:ident, $($field:ident : $value:expr),+) => {
                assert_eq!(check_sample(Sample { $($field: $value,)+ ..c }).verified, $reason, "{host:?} {variant:?}");
            };
        }
        expect!(MissingHost, host:None);
        expect!(MissingHost, build:None);
        expect!(MissingHost, supported_build:false);
        expect!(WrongDocument, saved:(2,1));
        // Delayed callback after detach: the same document, a stale generation.
        expect!(WrongDocument, opened:(1,2));
        expect!(WrongDocument, reopened:Some(((2,1),truth)));
        expect!(MissingReopen, reopened:None);
        expect!(WrongAnswer, reopened:Some(((1,1),wrong)));
        expect!(WrongAnswer, observed:Some(wrong));
        expect!(WrongAnswer, observed:Some(PdfPages(2)));
        expect!(VersionOnly, observed:None);
        expect!(WrongAnswer, probe:Matched);
        expect!(WrongAnswer, probe:Mismatch,expected:Mismatch);
        expect!(SizeLimit, probe:Limited);
        expect!(Timeout, timeout:true);
        expect!(MissingRights, may_read:false);
        expect!(MissingRights, may_observe_save:false);
        expect!(MissingRights, may_distribute:false);
        println!("T32_SYNTHETIC {:?} real_host=BLOCKED", check_sample(c));
    }
}
