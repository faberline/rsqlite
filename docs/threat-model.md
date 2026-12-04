# Threat model

State: draft. The crate has the `Database` API (`src/db.rs`) with the file reader and writer.

## What an attacker controls

- **The database file.** A caller can open a file from an unknown source. Every
  byte of the file is untrusted input: the header, the page contents, the
  pointers between pages and the record sizes.
- **The SQL text.** A caller can pass SQL text from an unknown source.

## Rules

- A malformed file or a malformed statement gives an error. It does not cause a
  panic, a read outside a buffer, a loop without an end or memory use without a
  limit.
- The crate forbids `unsafe` code.
- The product links no C code.

## Third-party components in the request path

None. rsqlite is a library. It has no ingress, no proxy and no sidecar.

## Supply chain

- The product has no dependency now.
- CI runs `cargo deny check` on each change. A daily workflow checks new
  advisories on the default branch.
- CI actions are pinned to a commit SHA.
