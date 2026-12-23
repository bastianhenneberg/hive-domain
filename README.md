# hive-domain

Pure Rust domain cores for Hive Mind and RustyMail: `hive-sync`, `hive-tasks`, later
`hive-calendar`, `hive-contacts`, `hive-vault`. No I/O, no web, no UI, no framework.
RustyMail embeds them locally (SQLite); Hive Mind Personal/Teams wrap them in Laravel Rust (Postgres).

Design: sync protocol draft (Automerge per record, server stores and relays changes only).
License: not decided yet — do not publish.
