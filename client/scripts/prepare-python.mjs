import { execFileSync } from 'node:child_process'
import { createHash } from 'node:crypto'
import { existsSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs'
import { fileURLToPath } from 'node:url'
import path from 'node:path'

const client = fileURLToPath(new URL('../', import.meta.url))
const version = '3.13.12'
const name = `python-${version}-embed-amd64.zip`
const archive = path.join(client, name)
const runtime = path.join(client, 'src-tauri', 'runtime', 'python')
const expected = '76f238f606250c87c6beac75dccd35ee99070a13490555936abb6cb64ecce3d0'
const run = (file, args) => execFileSync(file, args, { stdio: 'inherit', windowsHide: true })

if (!existsSync(archive)) {
  run('curl.exe', ['--fail', '--location', '--proto', '=https', '--retry', '2',
    '--remove-on-error', '-o', archive, `https://www.python.org/ftp/python/${version}/${name}`])
}
if (createHash('sha256').update(readFileSync(archive)).digest('hex') !== expected) {
  throw new Error(`CPython SHA-256 mismatch: remove ${archive} and retry`)
}
const marker = path.join(runtime, '.archive-sha256')
const abi = 'python' + version.split('.').slice(0, 2).join('')
const required = ['python.exe', `${abi}.dll`, `${abi}.zip`, `${abi}._pth`, 'LICENSE.txt']
const cached = existsSync(marker) && readFileSync(marker, 'utf8') === expected &&
  required.every(file => existsSync(path.join(runtime, file)))
if (cached) {
  console.log(`Reusing CPython ${version}, skipping extraction`)
} else {
  mkdirSync(runtime, { recursive: true })
  run('tar.exe', ['-xf', archive, '-C', runtime])
}
run(path.join(runtime, 'python.exe'), ['-I', '-X', 'utf8', '-c',
  'import sys, json, math, importlib.abc, tempfile, threading; print(sys.version)'])
if (!cached) writeFileSync(marker, expected)
