//! On 64-bit Arm, the stream is deciphered by the processor's own AES
//! instructions, because the build asks for them (`.cargo/config.toml`).
//! A `RUSTFLAGS` set in the environment replaces those flags: this says so
//! instead of leaving a stream deciphered many times slower.

#![cfg(target_arch = "aarch64")]

#[test]
#[allow(unexpected_cfgs)]
fn the_build_has_aes_deciphered_by_the_processor() {
    assert!(
        cfg!(aes_armv8) && cfg!(polyval_armv8),
        "built without `--cfg aes_armv8 --cfg polyval_armv8`: AES-GCM runs in plain code"
    );
    // Windows tells a program nothing of its processor: only what the build
    // allows is used.
    if cfg!(windows) {
        assert!(cfg!(target_feature = "aes"), "built without `+aes` for Windows on Arm");
    }
}
