# ente-rune

A native [Ente Photos](https://ente.io) desktop client for Linux, macOS and Windows, written in Rust on
the [Rune](https://github.com/anomalyco/rune) UI framework. Early work: the window shell renders;
login, sync and the gallery are in progress ([plan](docs/PLAN.md)).

```sh
cargo run -p ente-desktop                                   # open the window
cargo run -p ente-desktop -- --snap shell.png --scene shell # render headless to a PNG
scripts/guardrails.sh                                       # repo invariants, seconds
```

Contributor rules: [AGENTS.md](AGENTS.md). Layout: [ARCHITECTURE.md](ARCHITECTURE.md).
Licensed AGPL-3.0-only ([LICENSE](LICENSE)), as is the upstream Ente code it builds on.
