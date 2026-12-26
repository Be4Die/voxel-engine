# engine

Библиотеки для воксельных игр на Rust 2024. В этом репозитории есть собственная сцена, редактор и тестовые данные. Сборка не обращается к игре или к исходникам C++.

## Запуск

Нужны Rust stable с Cargo, системный компилятор C/C++, CMake и pkg-config. На Linux нужны заголовки ALSA, библиотеки X11 или Wayland, xkbcommon и драйвер Vulkan или OpenGL. Проверенная версия Rust — 1.100.1.

```sh
cargo build --locked --release --workspace
cargo run --locked --release -p engine-client --example sandbox
```

[Песочница](client/examples/README.md) позволяет редактировать остров и вращать камеру. [Редактор ресурсов](editor/README.md) открывает локальный каталог VOXB, PNG и JSON. Перед изменением ресурсов сделайте копию каталога. Для работы редактора нужен браузер с WebGL.

## Устройство

| Пакет | Назначение |
|---|---|
| `engine-core` | Секции вокселей, двоичные форматы, RLE, VOXB, структуры, физика AABB, трассировка лучей |
| `engine-client` | Жадное объединение граней, GPU-буферы, освещение, тени, небо, частицы, отрисовка UI, интерполяция, микшер и аудиовыход |
| `engine-server` | Чтение индексированных регионов, двухслойное хранилище SQLite, WebSocket и опциональный TLS |
| `engine-editor` | Локальный HTTP-сервис и редактор в браузере. В комплекте Three.js и OrbitControls с лицензией |

Размеры колонок задаёт игра через параметры `Chunk<S, H>`. Пустые и однородные секции хранят один тег. У смешанной секции есть непрерывный массив тегов. Движок передаёт прикладному коду решение о материале и столкновениях. Колонки в хранилище представляют собой двоичные данные игры. Слой active имеет приоритет над base. Группа записей становится видимой после успешного COMMIT.

Клиент использует winit и wgpu. Для окон EGL передаётся дескриптор дисплея. Для рендера в текстуру есть отдельный `Capture`. Если wgpu недоступен на старом браузере, приложение может создать холст с `data-renderer="webgl1"`. Реализация WebGL 1 поддерживает устройства без расширения 32-битных индексов. Комплект шейдеров на этом пути упрощён.

Цикл симуляции, предсказание конкретных действий, карта и правила репликации остаются в игре. Библиотека не запускает собственный сервер и не загружает игровые файлы при инициализации.

## Проверки

```sh
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace --all-targets
cargo test --locked -p engine-client --example sandbox -- --ignored
cargo run --locked --release -p engine-client --example sandbox -- --headless --backend vulkan
cargo run --locked --release -p engine-client --example sandbox -- --headless --backend gl
cargo check --locked -p engine-client --target wasm32-unknown-unknown
```

Для графических проверок нужен адаптер. Для последней команды установите цель через `rustup target add wasm32-unknown-unknown`. WASM собирается только для клиентского пакета. SQLite, редактор и сетевой сервер в браузерную сборку не входят.
