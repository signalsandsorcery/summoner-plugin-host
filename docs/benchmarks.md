# What a separate process costs

A plug-in in another process can't take your application down. This page says what that costs, and how to measure it on
your machine.

```sh
cargo build-host
cargo run --release -p summoner-host --example bench -- <the path it printed>
```

The benchmark opens no audio device. It plays the audio callback's part itself, one block every block period, and prints
one JSON object a line. Its callback runs on an ordinary thread, without the audio priority that a device's callback has;
the host program's chain threads do ask the system for it. [Its source](../crates/summoner-host/examples/bench.rs)
explains each figure. Name a VST3 bundle and a class id to measure with a plug-in of yours.

## Figures

Intel Core i7-7700 (4 cores, 8 threads, 2017), Linux 5.15, 48 kHz, 10 seconds a row, an otherwise idle machine. Every
chain is a processor thread of its own in the host program. "Empty" chains hold one empty slot, so they show the exchange
alone. "Gain" chains hold one small VST3 plug-in.

| Chains | Block | Block period | Callback, median | Answered, 99 of 100 blocks (empty) | Answered (gain) | Part of the period |
|---:|---:|---:|---:|---:|---:|---:|
| 1 | 64 | 1,333 µs | 2 µs | 56 µs | 58 µs | 4 % |
| 1 | 128 | 2,667 µs | 4 µs | 58 µs | 60 µs | 2 % |
| 1 | 512 | 10,667 µs | 15 µs | 34 µs | 74 µs | 1 % |
| 4 | 128 | 2,667 µs | 8 µs | 76 µs | 78 µs | 3 % |
| 16 | 128 | 2,667 µs | 78 µs | 141 µs | 154 µs | 6 % |
| 64 | 128 | 2,667 µs | 178 µs | 313 µs | 315 µs | 12 % |

- **Callback:** the time the audio callback spends on all chains: writing the block, waking the host program, and mixing
  what came back.
- **Answered:** from the start of the callback until the last chain has its block ready.
- **Part of the period:** the larger "answered" figure as a part of the period. The rest is what plug-ins may use.

No block was late in any row.

| | Empty | Gain |
|---|---:|---:|
| Start of the host program until it answers | 2.3 ms | 4.3 ms |
| Start until a chain can play | 3.2 ms | 8.3 ms |
| Offline, 1 plug-in, blocks of 512 | | 471 times realtime |
| Offline, 8 plug-ins in one chain | | 274 times realtime |

The live exchange also delays the sound by one block (two, if you ask for more safety). That is its real price: the
callback sends a block and plays the answer to the one before, so it never waits for a plug-in.

### Windows

Intel Core i7-8750H (6 cores, 12 threads, a 2018 laptop), Windows 11, 48 kHz, 10 seconds a row, the median of five runs.

| Chains | Block | Block period | Callback, median | Answered, 99 of 100 blocks (empty) | Answered (gain) | Part of the period |
|---:|---:|---:|---:|---:|---:|---:|
| 1 | 64 | 1,333 µs | 4 µs | 88 µs | 88 µs | 7 % |
| 1 | 128 | 2,667 µs | 5 µs | 90 µs | 90 µs | 3 % |
| 1 | 512 | 10,667 µs | 13 µs | 101 µs | 109 µs | 1 % |
| 4 | 128 | 2,667 µs | 12 µs | 118 µs | 123 µs | 5 % |
| 16 | 128 | 2,667 µs | 99 µs | 168 µs | 167 µs | 6 % |
| 64 | 128 | 2,667 µs | 368 µs | 501 µs | 503 µs | 19 % |

One chain block of 2,400,000 was late, in one run with 64 gain chains.

| | Empty | Gain |
|---|---:|---:|
| Start of the host program until it answers | 30 ms | 30 ms |
| Start until a chain can play | 33 ms | 39 ms |
| Offline, 1 plug-in, blocks of 512 | | 380 times realtime |
| Offline, 8 plug-ins in one chain | | 199 times realtime |

## Is an in-process mode needed?

Not for these figures. With one chain the exchange leaves 96 % of a 64-frame block, and with 64 chains it leaves 88 % of a
128-frame block, while a crash stays outside your application. An in-process mode would save the block of delay. That
matters to an application that plays a single plug-in live at the smallest block sizes.

Figures from different machines or power settings don't compare. Measure on the machine you care about, with other work
stopped.
