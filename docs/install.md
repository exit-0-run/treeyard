# Install

`treeyard` is one binary (static on Linux). It needs `git` on the server and on nodes: the server
reads objects with `git cat-file` and merges lines with `git merge-file`. With git 2.44 or newer it
passes `--diff-algorithm histogram`, the diff of git's own merges
([release notes](https://raw.githubusercontent.com/git/git/master/Documentation/RelNotes/2.44.0.adoc),
opened 2026-10-18). Older git (Ubuntu 24.04 ships 2.43) works too: the server says once that it uses
merge-file's default diff, so in rare cases a merge can come out clean where `git merge` conflicts, or
the other way round.

## From a release directory

A release is a directory (or URL) with one archive per platform, `SHA256SUMS` and `install.sh`.
`install.sh` picks the archive for this machine, checks its SHA-256, and copies the binary to
`~/.local/bin` (change it with `--prefix`). It needs no root rights.

```text
curl -fsSL https://github.com/exit-0-run/treeyard/releases/latest/download/install.sh | sh   # newest GitHub release
sh dist/install.sh --from dist                 # a local release directory
sh install.sh --from https://HOST/PATH/v0.4.0  # any URL that serves the same files
```

| Archive | Platform | Built with |
|---|---|---|
| `treeyard-0.4.0-aarch64-apple-darwin.tar.gz` | macOS on Apple Silicon | `cargo build --release` |
| `treeyard-0.4.0-x86_64-unknown-linux-musl.tar.gz` | Linux x86_64, static (musl) | `cargo zigbuild` |
| `treeyard-0.4.0-aarch64-unknown-linux-musl.tar.gz` | Linux arm64, static (musl) | `cargo zigbuild` |

Published releases: https://github.com/exit-0-run/treeyard/releases. To build one yourself, see the next section.

## Build the release directory

```text
sh scripts/dist.sh
```

It builds this machine's target and, when `cargo-zigbuild` and `zig` are on `PATH`, the two Linux
musl targets. It writes `dist/treeyard-<version>-<target>.tar.gz`, `dist/SHA256SUMS` and
`dist/install.sh`. `dist/` is gitignored. The script uploads nothing.

Cross-build tools, kept outside the repo (no global install needed):

```text
rustup target add x86_64-unknown-linux-musl aarch64-unknown-linux-musl
cargo install --locked --root "$TOOLS" cargo-zigbuild      # 0.23.4 worked on 2026-10-18
# zig 0.15.2 from https://ziglang.org/download/ (check the SHA-256 in index.json), unpacked in $TOOLS
PATH="$TOOLS/bin:$TOOLS/zig-aarch64-macos-0.15.2:$PATH" sh scripts/dist.sh
```

An Intel Mac (`x86_64-apple-darwin`) build is not in the list. `DIST_TARGETS="x86_64-apple-darwin"
sh scripts/dist.sh` should work after `rustup target add x86_64-apple-darwin`, but no one ran it.

## From source

```text
make release                     # target/release/treeyard
cp target/release/treeyard ~/.local/bin/
```

Rust 2024 edition (rustc 1.85 or newer; this repo builds with 1.99.1). `make check` runs format,
clippy and all tests.

## TLS

A server that listens beyond loopback should speak HTTPS: tokens travel in the `Authorization` header.
`treeyard serve` takes a certificate chain and its private key (PEM) and then serves the API, MCP, the
event stream and git on the same port over TLS. Without the two flags it serves plain HTTP; with tokens on an address beyond loopback it then refuses
to start unless `--plaintext-ok` is passed (for a TLS proxy on another host).

```text
treeyard serve --data D --addr 0.0.0.0:7420 --tls-cert /etc/treeyard/cert.pem --tls-key /etc/treeyard/key.pem
# or: TREEYARD_TLS_CERT=... TREEYARD_TLS_KEY=... treeyard serve --data D --addr 0.0.0.0:7420
```

Only one of the two, a file that is not PEM, or a key that does not belong to the certificate stops
the server at start. The certificate is read once: after renewing it, restart the server.

With a certificate from a public CA, clients need nothing. With your own CA (or a self-signed
certificate), give clients the CA file:

```text
# a self-signed certificate for one host, valid a year (OpenSSL 1.1.1 or newer)
openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -nodes -days 365 \
  -keyout key.pem -out cert.pem -subj "/CN=treeyard.internal" \
  -addext "subjectAltName=DNS:treeyard.internal,IP:10.0.0.5" \
  -addext "basicConstraints=critical,CA:FALSE"

export TREEYARD_CA_FILE=/etc/treeyard/cert.pem          # treeyard call, mcp, workspace, connect
treeyard call status '{}' --url https://treeyard.internal:7420
GIT_SSL_CAINFO=/etc/treeyard/cert.pem git clone https://x:$TREEYARD_TOKEN@treeyard.internal:7420/git
```

`TREEYARD_CA_FILE` replaces the public roots for TreeYard's clients: they then trust only the
certificates in that file. A file that cannot be read is an error. No flag turns certificate
verification off. The name in the URL must be one the certificate names (`subjectAltName`). A
self-signed certificate must not be marked as a CA (`CA:FALSE` above; OpenSSL's default is `CA:TRUE`),
or TreeYard's clients refuse it (`CaUsedAsEndEntity`).

The other way is to end TLS at a reverse proxy on the same machine and keep TreeYard on loopback. With
[Caddy](https://caddyserver.com/docs/quick-starts/reverse-proxy), which gets and renews a public
certificate by itself, the whole Caddyfile is:

```text
treeyard.example.com
reverse_proxy 127.0.0.1:7420
```

TLS is rustls with the ring provider, built into the binary: no OpenSSL at build or run time. TLS 1.2
and 1.3, HTTP/1.1. A handshake that takes more than 10 s is dropped. Tests: `cargo test --test tls`.

## Checked on 2026-10-18

- `sh scripts/dist.sh` on the macOS arm64 machine built all three archives (about 50 s with warm
  caches) and wrote `SHA256SUMS`. The Linux binaries are `ELF 64-bit LSB executable ... statically
  linked` (`file`).
- `sh dist/install.sh --from dist --prefix <empty dir>` printed `installed treeyard 0.1.0 ...
  (checksum ok)`. With one byte appended to the archive it printed `install: checksum mismatch` and
  exited 1 without installing.
- In `alpine:3` containers (Docker on the same machine), `install.sh` installed the arm64 archive
  (native) and the x86_64 archive (emulated). Then `scripts/check-quickstart.sh docs/quickstart.md`
  passed on both, with git 2.54.0 from Alpine.
- 0.1.1: in an `ubuntu:24.04` container (git 2.43.0), `install.sh` installed the arm64 archive, and
  `scripts/check-quickstart.sh docs/quickstart.md` and `examples/swarm-demo.sh --agents 10 --pairs 2`
  passed. 0.1.0 failed the same demo there (`unknown option 'diff-algorithm'`).
- 0.1.2: the same checks passed on macOS arm64 and in `ubuntu:24.04` (git 2.43.0), installed from `dist/`.
- 0.1.3: the same checks passed on macOS arm64 and in `ubuntu:24.04` (git 2.43.0); on macOS, `POST /mcp`
  answered 401 with `WWW-Authenticate` without a token, accepted a bare token, and answered `GET` with 405.
- 0.2.0: `scripts/dist.sh` built all four archives; `install.sh --from dist` installed on macOS arm64 and
  in `ubuntu:24.04` (git 2.43.0), where `scripts/check-quickstart.sh docs/quickstart.md` and
  `examples/swarm-demo.sh --agents 10 --pairs 2` passed. The quickstart was not re-run on macOS.
- 0.3.0: `scripts/dist.sh` built all four archives (cargo-zigbuild 0.25.1, zig 0.17.0); `install.sh --from dist`
  installed on macOS arm64, where `scripts/check-quickstart.sh docs/quickstart.md` passed, and in `ubuntu:24.04`
  (git 2.43.0), where the quickstart check and `examples/swarm-demo.sh --agents 10 --pairs 2` passed. The static
  arm64 binary served HTTPS with a token in `alpine:3` (`serve --tls-cert --tls-key`, `TREEYARD_CA_FILE`).
- 0.4.0: `scripts/dist.sh` built all four archives; `install.sh --from dist` installed on macOS arm64, on Debian 12
  arm64 (git 2.39.5) and in `ubuntu:24.04` x86_64, and `scripts/check-quickstart.sh docs/quickstart.md` passed on
  all three. On Debian 12 the installed static binary ran a command with `workspace exec --sandbox` as an
  unprivileged user (bubblewrap 0.12), and `tests/sandbox.rs` built for musl passed there.
