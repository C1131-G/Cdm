#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let _ = librqbit_core::torrent_metainfo::torrent_from_bytes(data);
});
