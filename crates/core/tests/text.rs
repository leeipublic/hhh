use hhh_core::text::delta;
#[test]
fn docx_01() {
    assert_eq!(
        delta("She left the light on.", "She left the porch light on."),
        Some((6, 0))
    );
    assert_eq!(delta("한", "한"), Some((0, 0)));
    assert_eq!(delta("빛", "👨‍👩‍👧‍👧 빛"), Some((2, 0)));
    assert_eq!(delta("a b", "b a"), Some((2, 2)));
    assert_eq!(delta("가나다", "가다"), Some((0, 1)));
    assert_eq!(delta("", &"x".repeat(1_000_001)), None);
}
#[test]
fn myers_matches_lcs_for_short_repeated_sequences() {
    let words: Vec<String> = (1..32).map(|i| format!("{i:b}")[1..].to_owned()).collect();
    for a in &words {
        for b in &words {
            let mut lcs = [[0u32; 5]; 5];
            for (i, x) in a.bytes().enumerate() {
                for (j, y) in b.bytes().enumerate() {
                    lcs[i + 1][j + 1] = if x == y {
                        lcs[i][j] + 1
                    } else {
                        lcs[i][j + 1].max(lcs[i + 1][j])
                    };
                }
            }
            let len = lcs[a.len()][b.len()];
            assert_eq!(
                delta(a, b),
                Some((b.len() as u32 - len, a.len() as u32 - len))
            );
        }
    }
}
