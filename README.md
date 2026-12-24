# hive-domain

Pure Rust domain cores for Hive Mind and RustyMail: `hive-sync`, `hive-tasks`, later
`hive-calendar`, `hive-contacts`, `hive-vault`. No I/O, no web, no UI, no framework.
RustyMail embeds them locally (SQLite); Hive Mind Personal/Teams wrap them in Laravel Rust (Postgres).

Design: sync protocol draft (Automerge per record, server stores and relays changes only).

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or
[MIT license](LICENSE-MIT), at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted
for inclusion in this project by you, as defined in the Apache-2.0 license,
shall be dual licensed as above, without any additional terms or conditions.
