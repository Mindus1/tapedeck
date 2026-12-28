#![no_main]

libfuzzer_sys::fuzz_target!(|input: &str| tapedeck::fuzzing::text(input));
