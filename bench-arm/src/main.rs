use aes_gcm::{Aes128Gcm, KeyInit, Nonce, aead::AeadInPlace};
use cbc::cipher::{BlockDecryptMut, BlockEncryptMut, KeyIvInit, block_padding::Pkcs7};
use std::time::Instant;

fn main() {
    println!("target features: aes={} sha2={} lse={}", cfg!(target_feature = "aes"), cfg!(target_feature = "sha2"), cfg!(target_feature = "lse"));
    let key = [7u8; 16];
    // One picture of a 4K stream at about 150 Mbit/s and 120 Hz: ~160 KB.
    let frame = 160 * 1024;
    let gcm = Aes128Gcm::new_from_slice(&key).unwrap();
    let nonce = Nonce::from_slice(&[1u8; 12]);
    let mut buf = vec![3u8; frame];
    let tag = gcm.encrypt_in_place_detached(nonce, b"", &mut buf).unwrap();
    let rounds = 400;
    let start = Instant::now();
    for _ in 0..rounds {
        let mut b = buf.clone();
        gcm.decrypt_in_place_detached(nonce, b"", &mut b, &tag).unwrap();
        std::hint::black_box(&b);
    }
    let t = start.elapsed();
    println!("AES-128-GCM: {:.0} MB/s, {:.3} ms per 160 KB picture", (frame * rounds) as f64 / t.as_secs_f64() / 1e6, t.as_secs_f64() * 1e3 / rounds as f64);

    let iv = [2u8; 16];
    let pkt = 1024;
    let enc = cbc::Encryptor::<aes::Aes128>::new(&key.into(), &iv.into()).encrypt_padded_vec_mut::<Pkcs7>(&vec![5u8; pkt]);
    let n = 50_000;
    let start = Instant::now();
    for _ in 0..n {
        let d = cbc::Decryptor::<aes::Aes128>::new(&key.into(), &iv.into()).decrypt_padded_vec_mut::<Pkcs7>(&enc).unwrap();
        std::hint::black_box(&d);
    }
    let t = start.elapsed();
    println!("AES-128-CBC (sound packets): {:.0} MB/s", (enc.len() * n) as f64 / t.as_secs_f64() / 1e6);
}
