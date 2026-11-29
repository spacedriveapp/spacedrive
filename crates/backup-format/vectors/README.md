# Backup format vectors

These files pin every byte the draft backup format writes. They are generated
by `cargo run -p sd-backup-format --bin vectors` and checked by two tests:
`vectors_are_current` regenerates them and fails on any difference, and
`checked_in_vectors_conform` opens and verifies them through the public API.
Run `cargo run -p sd-backup-format --bin conformance [dir]` to check another
directory, for example one written by a second implementation.

Do not edit a value by hand. Change the generator and regenerate.

## Inputs

- Every key is `BLAKE3("spacedrive test vector: " || label)`, with the label
  recorded next to it. These keys are public. Never use them for a real drive.
- Every random value (nonces, HPKE ephemeral keys) is drawn from the BLAKE3
  extendable output of `"spacedrive test vector: " || label || " entropy"`,
  with the label recorded as `entropy_label`.
- `pattern` inputs are `i mod 251` for byte `i`.
- Byte strings are lowercase hex; JSON records carry binary fields as
  base64url without padding, as the format does.

## Provisional choices

The format leaves these open. The vectors pin one answer each so they can
exist, and will change if the format settles differently:

- FastCDC: the `fastcdc` crate's 2020 algorithm at normalization level 1
  with its default gear table. `chunking.json` records cut points.
- zstd level 3 for index and manifest plaintexts. Sealed index objects
  depend on the zstd library version in `Cargo.lock`.
- Device id grammar: 1 to 64 characters from `[a-z0-9_-]`.
- Keyring serialization inside a recovery blob: canonical JSON of
  `{"format":1,"kind":"keyring","epochs":[{"epoch":n,"key":"..."}]}`.
- The index decompression cap defaults to 64 MiB.

Chain rules across device list and root versions (forks, repairs,
recoveries, the removed-id set) have no vectors here yet.
