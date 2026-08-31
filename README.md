# MultiHost Monitor

MultiHost Monitor is a compact Linux desktop dashboard for observing CPU, memory,
network, and disk activity on several hosts at once. This repository currently
contains the first UI prototype: metrics are generated locally and SSH is not
connected yet.

## Prototype features

- adaptive layouts for one to six hosts;
- automatic pages with at most six hosts and a ten-host limit;
- a per-metric overview with a common scale;
- detailed CPU, memory, network, and disk views;
- global sampling intervals from 1 to 60 seconds;
- pause, add, remove, and drag-to-reorder host cards;
- system/light/dark themes;
- English and Russian translations with system-locale selection;
- persisted host order and UI preferences.

The add-host dialog deliberately performs only a prototype validation. A real,
mandatory SSH and `/proc` capability test belongs to the next implementation
stage.

## Run

```shell
cargo run
```

The supported development target is Ubuntu 24.04 or newer.

## Translations

Translations live in `assets/i18n`. English is the fallback language. Add a new
JSON resource and register it in `src/i18n.rs` to add another language without
changing UI code.

