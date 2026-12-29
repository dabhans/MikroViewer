#!/usr/bin/env node
// Builds the Rust app and packs it into dist/: the installer, latest.yml (which the installed app
// reads to find updates) and the portable exe.
//
//   npm run dist
//
// The installer is made by electron-builder with the settings in electron-builder.yml. It has the
// same app id as the Electron versions (0.5.0 and older), so it replaces them.

import { spawnSync } from 'node:child_process'
import fs from 'node:fs'
import os from 'node:os'
import path from 'node:path'

const root = path.resolve(import.meta.dirname, '..')
const { version } = JSON.parse(fs.readFileSync(path.join(root, 'package.json'), 'utf8'))
const publish = process.argv.includes('--publish') ? 'always' : 'never'

const run = (command, cwd) => {
  const r = spawnSync(command, { cwd, stdio: 'inherit', shell: true })
  if (r.status !== 0) process.exit(r.status ?? 1)
}

// Rust puts source paths in the exe; this takes the user's folder out of them.
const home = os.homedir()
const cargoHome = process.env.CARGO_HOME ?? path.join(home, '.cargo')
const remap = [[home, '~'], [cargoHome, 'cargo']].map(([from, to]) => `'--remap-path-prefix=${from}=${to}'`)
const config = `target.x86_64-pc-windows-msvc.rustflags=[${remap.join(',')}]`

// From rust/, so that rust/.cargo/config.toml applies as well.
run(`cargo build --release --locked --bin mikroviewer --config "${config}"`, path.join(root, 'rust'))

const exe = path.join(root, 'rust', 'target', 'release', 'mikroviewer.exe')
const app = path.join(root, 'dist', 'app')
fs.rmSync(app, { recursive: true, force: true })
fs.mkdirSync(app, { recursive: true })
fs.copyFileSync(exe, path.join(app, 'MikroViewer.exe'))
if (fs.readFileSync(exe).toString('latin1').toLowerCase().includes(home.toLowerCase())) {
  console.error('The exe contains the path of the user folder.')
  process.exit(1)
}

// The program is a single exe, so the portable version is just a copy of it.
fs.copyFileSync(exe, path.join(root, 'dist', `MikroViewer-${version}-portable.exe`))

run(`npx electron-builder --win nsis --prepackaged dist/app --publish ${publish}`, root)
