#![no_main]

libfuzzer_sys::fuzz_target!(|input: &[u8]| {
    if let Ok(answer) = serde_json::from_slice(input) {
        tapedeck::fuzzing::json(&answer);
    }
});
