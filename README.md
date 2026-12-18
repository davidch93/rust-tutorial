# Rust Tutorial

Small Rust examples in a Cargo workspace, one crate per app. The Rust version is pinned in `rust-toolchain.toml`
(edition 2024). Run every command from the repository root.

## wordcount

Counts the lines, words and bytes of the files given, or of stdin when none is given, like `wc`, with a total line for
more than one file. A file that can't be read is reported on stderr and makes the exit code 1, and the other files are
still counted.

```sh
cargo run -p wordcount -- README.md AGENTS.md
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
`507` until some are deleted. Each request is logged on stderr. On `Ctrl+C`
or `SIGTERM` the server stops accepting connections, lets requests in flight finish (up to 10 seconds) and exits with 0.
Data resets when the server restarts.

## Checks

Formatting, clippy with warnings as errors and the tests, all with `--locked`, in a container (also run in GitHub
Actions). Downloads stay in the `tutorial-cache` Docker volume.

```sh
./check
```
