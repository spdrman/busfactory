use std::num::NonZeroU16;

use busfactory_supervisor::pty::ScreenBuffer;

struct Rng(u64);

impl Rng {
    fn below(&mut self, bound: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % bound
    }
}

fn piece(rng: &mut Rng) -> Vec<u8> {
    match rng.below(12) {
        0..=2 => (0..rng.below(40))
            .map(|_| b'a' + rng.below(26) as u8)
            .collect(),
        3 => "漢字🙂".repeat(1 + rng.below(20) as usize).into_bytes(),
        4 => "e\u{301}\u{200d}\u{feff}".into(),
        5 => vec![[b'\r', b'\n', 8, 9, 0x0b, 0x0c][rng.below(6) as usize]],
        6 => format!("\x1b[{};{}r", rng.below(60), rng.below(60)).into_bytes(),
        7 => format!(
            "\x1b[?{}{}",
            [1, 6, 7, 25, 47, 1049, 1000, 2004][rng.below(8) as usize],
            ["h", "l"][rng.below(2) as usize]
        )
        .into_bytes(),
        8 => format!(
            "\x1b{}",
            ["7", "8", "M", "c", "=", ">", "g"][rng.below(7) as usize]
        )
        .into_bytes(),
        _ => {
            let finals = b"ABCDEFGHJKLMPSTXZ@dfmsu";
            let first = [0, 1, 2, 5, 30, 200, 1000, 1000][rng.below(8) as usize];
            let second = [0, 1, 2, 5, 30, 200, 1000][rng.below(7) as usize];
            let mut bytes = if rng.below(2) == 0 {
                format!("\x1b[{first}")
            } else {
                format!("\x1b[{first};{second}")
            }
            .into_bytes();
            bytes.push(finals[rng.below(finals.len() as u64) as usize]);
            bytes
        }
    }
}

fn seeds() -> u64 {
    if std::env::var_os("BUSFACTORY_FUZZ_LONG").is_some() {
        60_000
    } else {
        400
    }
}

fn fuzz(resizes: bool) -> u32 {
    let mut rebuilt = 0;
    for seed in 1..=seeds() {
        let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15));
        let mut rows = 5 + rng.below(40) as u16;
        let mut cols = 20 + rng.below(120) as u16;
        let mut buffer = ScreenBuffer::new(rows, cols, 1000);
        for _ in 0..30 {
            if resizes && rng.below(10) == 0 {
                rows = 5 + rng.below(40) as u16;
                cols = 20 + rng.below(120) as u16;
                buffer.resize(rows, cols);
            }
            buffer.process(&piece(&mut rng));
            let (lines, _) = buffer.lines_and_cursor();
            assert_eq!(lines.len(), usize::from(rows), "seed {seed}");
        }
        rebuilt += buffer.rebuilt();
    }
    rebuilt
}

#[test]
fn issue_800_3_random_output_and_resizes_never_panic_out_of_the_buffer() {
    assert_eq!(
        fuzz(true),
        0,
        "the vt100 crate panicked and the buffer rebuilt itself: the containment held, but vt100 has a new bug to look at"
    );
}

#[test]
fn issue_800_3_random_output_without_resizes_never_panics_out_of_the_buffer() {
    assert_eq!(fuzz(false), 0);
}

#[test]
fn issue_800_3_a_zero_sized_window_is_a_one_cell_window() {
    let mut buffer = ScreenBuffer::new(0, 0, 10);
    buffer.process("漢字".as_bytes());
    buffer.resize(0, 0);
    let (lines, _) = buffer.lines_and_cursor();
    assert_eq!(lines.len(), usize::from(NonZeroU16::MIN.get()));
}
