# Rust vs Electron 0.5.0

Measured 2026-12-12 on Windows 11, 28 logical cores, with a game using about 6 of them. Both apps ran
side by side on a hidden desktop with equally large windows, connected to the same two mock routers.

| | Rust | Electron |
|---|---|---|
| Start until the window is visible (median of 10) | 234 ms | 482 ms |
| CPU, Overview, ~150 connections per router | 0.5 % of one core | 1.6 % |
| CPU, Connections page, ~2,000 connections per router | 3.1 % of one core | 4.8 % |
| Memory, Overview (private working set) | 52 MB | 110 MB |
| Memory, Connections page, ~2,000 connections | 74 MB | 168 MB |
| Processes | 1 | 4 |
| Program size, unpacked | 11.4 MB | 360 MB |

CPU and memory are averages of three 60 s runs after 30 s of warm-up. Adding up the plain working sets
gives 93 MB and about 1,140 MB, but that counts memory Electron's processes share several times.

Backend (`mv-bench run` vs the Electron version's TypeScript code in Node 24, 1 million log records, 362 MB):

| | Rust | TypeScript |
|---|---|---|
| Log search, from disk | 0.36-0.56 s (up to 8 threads) | 3.1-3.7 s (1 thread) |
| Filter records already in memory | 1-177 ms | 5-407 ms |
| Parse 200,000 firewall lines | 0.14 s | 0.25 s |
| "What happened" text for 100,000 records | 0.15 s | 0.18 s |

The Electron version's source, and `bench.ts` that timed its backend, are in the repository up to the tag `v0.6.0`.

## Run it again

The Electron app is 0.5.0, which is no longer in the releases. Build it from its tag: `git checkout v0.5.0`,
`npm install` and `npm run dist:dir`. The app is then in `dist/win-unpacked`.

1. Start two mock routers: `node scripts/mock-router.mjs --port 18728` and `--port 18729 --name branch-office`.
2. Create the routers for Rust: `mv-bench setup <dir> 18728 18729`.
3. Create them for Electron: start it with `MIKROVIEWER_USER_DATA=<dir>` and add them, or use
   `--remote-debugging-port` and `electron-attach.mjs`. Close it normally, or the passwords are lost.
4. `measure.ps1 -Rust .. -RustData .. -Electron .. -ElectronData .. -Label normal`.
   `liveRouters` must be 2 for both apps; otherwise an app wasn't connected and the run doesn't count.

The 2,000-connection runs used a modified copy of the mock router that keeps that many connections open.
