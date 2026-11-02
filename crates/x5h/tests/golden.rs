//! Byte-for-byte compatibility with the reference encoder (`TiMini-Print`).
//!
//! The fixtures were produced by the Python reference implementation for a
//! 384×48 test pattern using profile `d1` defaults (speed 10, energy 5000,
//! blackening 3, 2 paper advances, RLE on/off).

use x5h::{build_job, Bitmap, JobOptions, Profile};

fn test_pattern() -> Bitmap {
    const W: u16 = 384;
    const H: u16 = 48;
    let mut bm = Bitmap::white(W, H);
    for y in 0..H {
        for x in 0..W {
            let mut black = x < 4 || x >= W - 4 || y < 4 || y >= H - 4;
            if (i32::from(x) - i32::from(y) * 8).abs() < 3 {
                black = true;
            }
            if (40..120).contains(&x) && (16..32).contains(&y) {
                black = true;
            }
            bm.set(x, y, black);
        }
    }
    bm
}

fn defaults(rle: bool) -> JobOptions {
    JobOptions {
        rle,
        speed: 10,
        energy: 5000,
        blackening: 3,
        is_text: false,
        post_feed: 2,
        feed_padding: 0,
        query_state: true,
        line_feed_every: 200,
    }
}

#[test]
fn rle_job_matches_reference_bytes() {
    let job = build_job(&test_pattern(), &defaults(true), &Profile::D1);
    let golden = include_bytes!("testdata/golden_rle.bin");
    assert_eq!(
        job.len(),
        golden.len(),
        "longitud distinta: {} vs {}",
        job.len(),
        golden.len()
    );
    assert!(job == golden, "el job RLE no coincide byte a byte");
}

#[test]
fn raw_job_matches_reference_bytes() {
    let job = build_job(&test_pattern(), &defaults(false), &Profile::D1);
    let golden = include_bytes!("testdata/golden_raw.bin");
    assert!(job == golden, "el job RAW no coincide byte a byte");
}
