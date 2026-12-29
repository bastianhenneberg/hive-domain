# hive-domain

Pure Rust domain cores for Hive Mind and RustyMail. No I/O, no web, no UI, no framework.
RustyMail embeds them locally (SQLite); Hive Mind Personal/Teams wrap them in Laravel Rust (Postgres).

| Crate | What it holds |
|---|---|
| `hive-sync` | One Automerge document per record, the envelope, sync over a server that only stores and relays |
| `hive-record` | What every record module shares: guarded writes, derived ids, iCalendar lines |
| `hive-time` | Dates and times with and without a zone |
| `hive-tasks` | Tasks and lists: status, priority, subtasks, dependencies, own types as data, urgency; VTODO |
| `hive-calendar` | Events and calendars with recurrence; iCalendar |
| `hive-contacts` | A directory of people that builds itself from mail and the phone's address book; vCard |

Design: sync protocol draft (Automerge per record, server stores and relays changes only).

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or
[MIT license](LICENSE-MIT), at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted
for inclusion in this project by you, as defined in the Apache-2.0 license,
shall be dual licensed as above, without any additional terms or conditions.
