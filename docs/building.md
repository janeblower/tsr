# Сборка

Нужны `clang` и `rustup`; нужную версию Rust он поставит сам. Всё собранное лежит в `target/dist`:

```sh
dist/build.sh                                       # Linux: x86_64, aarch64, armv7 и SHA256SUMS
dist/windows.sh                                     # .exe и .zip для Windows; нужны Docker и zip
dist/synology/build.py target/dist/tsr-linux-*      # .spk для Synology; нужен Python 3.11
docker build -t tsr .                               # образ; нужен только Docker
docker build --target binary --output target/dist . # то же, но сам файл, без образа
```

Версия Rust записана в `rust-toolchain.toml`, `Cargo.toml` и `Dockerfile`: меняйте вместе.

Страница интерфейса уже собрана и лежит в `app/ui/dist`. После правки `app/ui/src` соберите её заново, нужны
Node 24 и pnpm:

```sh
cd app/ui
pnpm install --frozen-lockfile
pnpm check
pnpm build
```

Звук AC-3, E-AC-3 и DTS страница разжимает сама, модулями WebAssembly. Они тоже собраны и лежат в `app/sound`; сервер
от их исходников не зависит. После правки `app/sound`:

```sh
rustup target add wasm32-unknown-unknown
cd app/sound
cargo test --release --locked --features ac3
cargo test --release --locked --features dts
./build.sh
```

Проверки:

```sh
cargo fmt --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
cargo deny check
python3 dist/synology/test_build.py
# тесты для ARM64
export CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_RUNNER=qemu-aarch64-static
cargo test --workspace --locked --target aarch64-unknown-linux-musl
```

Фаззинг разборщиков: `libs/wire/fuzz/run.sh 60` и `libs/utp/fuzz/run.sh 60` (нужны `cargo-fuzz` и nightly).
Все цели `wire` сразу занимают около 10 ГБ памяти; если её меньше, назовите несколько: `libs/wire/fuzz/run.sh 60 peer magnet`.

Обмен по uTP с libtorrent в Docker: `libs/utp/interop/run.sh`. Стенд для сравнения с TorrServer - в
[tests/bench](../tests/bench/README.md).
