# Сборка

Проще всего собрать в Docker: кроме него, ничего не нужно.

```sh
docker build -t tsr .                               # образ
docker build --target binary --output target/dist . # то же, но сам файл, без образа
```

Без Docker сначала соберите страницу интерфейса, сервер встраивает её в себя. Нужны Node 24, pnpm, `rustup`
и компилятор C++:

```sh
app/dancers/build.sh                                # танцовщицы, около минуты; снова - только после правки app/dancers
cd app/ui
pnpm install --frozen-lockfile
pnpm build
```

Потом сам сервер. Нужны `clang` и `rustup`; нужную версию Rust он поставит сам. Всё собранное лежит в `target/dist`:

```sh
dist/build.sh                                       # Linux: x86_64, aarch64, armv7 и SHA256SUMS
dist/windows.sh                                     # .exe и .zip для Windows; нужны Docker и zip
cargo build --release --locked -p tsr               # на Mac: target/release/tsr под этот Mac
dist/synology/build.py target/dist/tsr-linux-*      # .spk для Synology; нужен Python 3.11
```

Версия Rust записана в `rust-toolchain.toml`, `Cargo.toml`, `app/sound/Cargo.toml`, `app/dancers/Cargo.toml` и
`Dockerfile`: меняйте вместе.

После правки `app/ui/src` соберите страницу заново, а за ней и сервер.

Танцовщиц рисует `app/dancers/build.sh` из роликов в `app/dancers/clips`: вырезает фон, уменьшает до крупных точек и
сжимает. Готовое лежит в `app/ui/public`, в репозиторий не попадает. Два числа можно поменять:

| Переменная | Что это | По умолчанию |
|---|---|---|
| `DANCERS_HEIGHT` | рост танцовщицы в точках, от 60 до 400 | 140 |
| `DANCERS_PER_BEAT` | рисунков на один удар, от 2 до 12 | 6 |

```sh
DANCERS_HEIGHT=200 DANCERS_PER_BEAT=8 app/dancers/build.sh
docker build --build-arg DANCERS_HEIGHT=200 --build-arg DANCERS_PER_BEAT=8 -t tsr .
```

Больше точек и рисунков - больше программа: при обычных числах танцовщицы занимают 0,9 МБ. Темп, повторы и порядок движений
- в `app/ui/src/features/dancers/dance.ts`, удары роликов - в `app/dancers/src/clips.rs`.

Звук AC-3, E-AC-3 и DTS страница разжимает сама, модулями WebAssembly. Они уже собраны и лежат в `app/sound`; сервер
от их исходников не зависит. После правки `app/sound`:

```sh
rustup target add wasm32-unknown-unknown
cd app/sound
cargo test --release --locked --features ac3
cargo test --release --locked --features dts
./build.sh
```

и соберите страницу заново: `pnpm build` сжимает её и эти модули, а сервер берёт их уже сжатыми из `app/ui/dist`.

Проверки:

```sh
cargo fmt --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
cargo deny check
(cd app/ui && pnpm check)
(cd app/dancers && cargo fmt --check && cargo clippy --all-targets --locked -- -D warnings && cargo test --locked)
python3 dist/synology/test_build.py
# тесты для ARM64
export CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_RUNNER=qemu-aarch64-static
cargo test --workspace --locked --target aarch64-unknown-linux-musl
```

На macOS пропускаются тесты, которым нужны другие адреса loopback, кроме `127.0.0.1`. Чтобы запустить и их, добавьте
адреса; после перезагрузки их снова не будет:

```sh
for ip in 127.0.0.2 127.81.{1..70}.1; do sudo ifconfig lo0 alias $ip; done
cargo test --workspace --locked -- --include-ignored
```

Фаззинг - проверка случайными данными того, что приходит от чужих: сообщений, имён файлов, заметок и настроек на диске.
Нужны `cargo-fuzz` и nightly:

```sh
tests/fuzz.sh 60 peer names                         # по минуте, обе цели рядом; упавшие данные - в fuzz/artifacts
JOBS=4 tests/fuzz.sh 600 dht                        # одна цель в четыре процесса
```

Без имён запускаются все цели сразу, это больше 10 ГБ памяти. Цели лежат в `fuzz/fuzz_targets` рядом с тем, что они
проверяют, и называются по-разному. Исправив падение, положите данные, которые его вызвали, в `fuzz/seeds/<цель>`.

Долгий фаззинг запускают на GitHub вручную: Actions, Fuzz, Run workflow. Каждой цели достаётся своя задача, новой тоже.
Начинает она с того, что нашёл прошлый запуск, а упавшие данные оставляет в артефакте `crash-<цель>`. Версия nightly
записана в `.github/workflows/fuzz.yml`; она не должна быть старше версии Rust.

Обмен по uTP с libtorrent в Docker: `libs/utp/interop/run.sh`. Стенд для сравнения с TorrServer и проверки
сбоями - в [tests/bench](../tests/bench/README.md).
