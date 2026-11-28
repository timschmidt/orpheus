#![no_main]
libfuzzer_sys::fuzz_target!(|data: &[u8]| orpheus_fm_fuzz::fm_groups(data));
