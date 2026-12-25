//! The reference session of 03 section 11 and 10 section 9: eight shifts, 100,000 transcript
//! lines (about 7 MB) on the first, 500 lines on each of the others, and 2,000 log rows. It is
//! deterministic, and generic over the backend so `busfactory-graph-causl` can include this file.
#![allow(dead_code)]

use busfactory_core::*;
use busfactory_graph::Graph;
use busfactory_provider::StreamChunk;

pub fn line(i: usize) -> String {
    format!("line {i:06} the quick brown fox jumps over the lazy dog and keeps going a while\n")
}

pub fn stream(shift: ShiftId, text: String) -> Msg {
    Msg::Stream {
        shift,
        chunks: vec![
            StreamChunk::TextDelta(text),
            StreamChunk::Usage(Usage {
                output_tokens: 3,
                ..Usage::default()
            }),
        ],
    }
}

pub fn big_session<G: Graph>(mk: fn() -> G) -> (App<G>, Vec<ShiftId>) {
    let mut app = App::new(mk(), || 1_700_000_000_000);
    let shifts: Vec<ShiftId> = (0..8).map(|_| ShiftId::new()).collect();
    for r in &shifts {
        app.step(Msg::ShiftStarted {
            shift: *r,
            driver: "driver".parse().unwrap(),
            role: Role::Driver,
            parent: None,
            model: ModelId("m".into()),
            account: AccountName("a".into()),
        })
        .unwrap();
    }
    // 100k lines into run 0, in 4 KiB frames.
    let mut chunk = String::new();
    for i in 0..100_000 {
        chunk.push_str(&line(i));
        if chunk.len() >= 4096 {
            app.step(stream(shifts[0], std::mem::take(&mut chunk)))
                .unwrap();
        }
    }
    app.step(stream(shifts[0], chunk)).unwrap();
    for r in &shifts[1..] {
        app.step(stream(*r, line(0).repeat(500))).unwrap();
    }
    for i in 0..2000 {
        app.step(Msg::IoError {
            context: format!("ctx {i}"),
            error: "e".into(),
        })
        .unwrap();
    }
    (app, shifts)
}
