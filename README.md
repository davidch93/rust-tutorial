# Rust Tutorial

Small Rust examples in a Cargo workspace, one crate per app. The Rust version is pinned in `rust-toolchain.toml`
(edition 2024). Run every command from the repository root.

## wordcount

Counts the lines, words and bytes of the files given, or of stdin when none is given, like `wc`, with a total line for
more than one file. A file that can't be read is reported on stderr and makes the exit code 1, and the other files are
still counted.

The flags `-l`, `-w` and `-c` print only the lines, words or bytes. They can be combined, also as `-lw`, and the numbers
always come in the order lines, words, bytes. Without a flag all three are printed. `-` reads stdin, `--` ends the
flags (so `-- -file` reaches a file whose name starts with a dash), and an unknown flag is an error (exit code 2).

```sh
cargo run -p wordcount -- README.md AGENTS.md
cargo run -p wordcount -- -lw README.md
echo "one two three" | cargo run -p wordcount
```

## todo

A to-do list on the command line, kept as JSON in the file given with `--file` (`todo.json` by default). Shows `clap`
for arguments and `serde` for the file.

```sh
cargo run -p todo -- add buy milk
cargo run -p todo -- add walk the dog
cargo run -p todo -- list
cargo run -p todo -- done 1
cargo run -p todo -- remove 2
cargo run -p todo -- --file other.json list
```

The list is never lost or mixed up. A save writes a temporary file and renames it over the list, so the file is always
the old list or the new one, whole (a `--file` that is a symbolic link stays one). Commands that change the list wait
for each other with a lock on `<file>.lock`; `list` doesn't wait. The next id is kept in `<file>.next`, so an id is never
given to a second item, also after the highest item is removed. Keep these two files next to the list (for a `--file`
that is a symbolic link, next to the file it points to).

## rest-api

The people API of `rest-api` in [go-tutorial](https://github.com/davidch93/go-tutorial), on `axum` and `tokio`, with
the data in memory. It listens on `127.0.0.1:8000` by default, so only this machine can reach it, and every request
needs the token in `REST_API_TOKEN` as a Bearer token. Without the token the server does not start.

```sh
REST_API_TOKEN=secret cargo run -p rest-api
```

In another terminal:

```sh
auth="Authorization: Bearer secret"
curl -H "$auth" localhost:8000/people
curl -H "$auth" localhost:8000/people/1
curl -H "$auth" "localhost:8000/find-people?firstname=john&lastname=doe"
curl -H "$auth" -X POST localhost:8000/people -d '{"id":"4","firstname":"Jane","lastname":"Roe"}'
curl -H "$auth" -X DELETE localhost:8000/people/4
```

Use `--addr` to listen elsewhere: `--addr 0.0.0.0:8000` listens on every network interface. The server speaks plain
HTTP, so the token travels in clear text: only do that on a network you trust, or behind something that adds TLS.
The token may use visible ASCII characters only, without spaces. Requests without the right token get `401`. A
`POST /people` body over 8 KiB is rejected with `413`, and once 1000 people are stored a new person is rejected with
`507` until some are deleted. Each request is logged on stderr.

Slow and idle clients are cut off: a connection whose request headers aren't complete within 5 seconds (also when it
sends nothing at all, and also on a keep-alive connection that already served a request) is closed, a request body that
isn't complete within 10 seconds of its headers gets `408` and the connection is closed, and a keep-alive connection
that waits 60 seconds for its next request is closed. The three limits are the `Timeouts` that `serve` takes. The
server speaks HTTP/1.1 only.

On `Ctrl+C` or `SIGTERM` the server stops accepting connections, lets requests in flight finish (up to 10 seconds),
closes idle keep-alive connections and exits with 0. Data resets when the server restarts.

## Checks

Formatting, clippy with warnings as errors and the tests, all with `--locked`, in a container (also run in GitHub
Actions). Downloads stay in the `tutorial-cache` Docker volume.

```sh
./check
```
