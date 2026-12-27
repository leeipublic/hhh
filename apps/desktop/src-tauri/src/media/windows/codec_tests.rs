//! Exercise the same padded BGRA rows and irregular timing as the Windows capture worker.

use super::*;

unsafe extern "C" {
    fn hhh_enc_bgra(
        enc: *mut Enc,
        pixels: *const u8,
        stride: u32,
        pts: i64,
        duration: i64,
        force: c_int,
        out: SampleFn,
        ctx: *mut c_void,
    ) -> c_int;
}

#[test]
fn padded_rows_keep_the_last_chroma_pair_and_forced_samples_seek_independently() {
    // Width has a two-pixel tail after the eight-pixel SSE2 blocks.
    const WIDTH: usize = 426;
    const HEIGHT: usize = 240;
    const STRIDE: usize = 4 * WIDTH + 88;
    let mut pixels = vec![255u8; STRIDE * HEIGHT];
    let mut encoder = Encoder::new(WIDTH as u32, HEIGHT as u32, 30).unwrap();
    let mut encoded = Vec::new();
    let times = [17_392, 430_117, 1_200_000];
    for (channel, &pts) in times.iter().enumerate() {
        for row in pixels.as_chunks_mut::<STRIDE>().0 {
            for (x, pixel) in row[..4 * WIDTH]
                .as_chunks_mut::<4>()
                .0
                .iter_mut()
                .enumerate()
            {
                pixel[..3].fill(0);
                if x >= WIDTH / 2 {
                    pixel[channel] = 240;
                }
            }
        }
        with_sink(
            &mut |s| {
                encoded.push(s);
                Ok(())
            },
            |out, ctx| {
                // SAFETY: the live encoder consumes HEIGHT rows and the borrowed
                // sink synchronously. No reference to either survives this call.
                unsafe {
                    hhh_enc_bgra(
                        encoder.0.as_ptr(),
                        pixels.as_ptr(),
                        STRIDE as u32,
                        pts,
                        33_333,
                        1,
                        out,
                        ctx,
                    )
                }
            },
        )
        .unwrap();
    }
    let avcc = encoder
        .finish(&mut |s| {
            encoded.push(s);
            Ok(())
        })
        .unwrap();
    assert_eq!(encoded.len(), times.len());
    for (channel, sample) in encoded.iter().enumerate() {
        assert_eq!(sample.pts_us, times[channel]);
        assert!(sample.key);
        let mut dec = Decoder::new(&avcc).unwrap();
        dec.decode(sample, true).unwrap();
        assert!(dec.wait().unwrap());
        let left = dec.pixel(40, 220).unwrap();
        assert!(left[..3].iter().all(|&v| v < 24), "{left:?}");
        let tail = dec.pixel(WIDTH as u32 - 1, 220).unwrap();
        assert!(tail[channel] > 208, "{tail:?}");
        assert!(tail[(channel + 1) % 3] < 32, "{tail:?}");
        assert_eq!(dec.pixel(WIDTH as u32, 0), None);
        let mut truncated = sample.clone();
        truncated.data.truncate(3);
        assert!(dec.decode(&truncated, true).is_err());
        assert!(dec.wait().is_err());
        assert_eq!(dec.pixel(40, 220), None);
    }
}
