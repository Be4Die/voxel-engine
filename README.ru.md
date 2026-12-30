# Voxel Engine

[![CI](https://github.com/Be4Die/voxel-engine/actions/workflows/ci.yml/badge.svg)](https://github.com/Be4Die/voxel-engine/actions/workflows/ci.yml) · [English](README.md) · **Русский**

Модульный движок на Rust для воксельных миров, которые можно менять во время игры. Ядро хранит блоки и рассчитывает столкновения, клиент строит геометрию и выводит кадры через **wgpu**, серверные библиотеки сохраняют изменения в SQLite. У ядра нет внешних зависимостей.

![Песочница Beacon — остров с маяком, деревянным причалом и парусником](docs/images/beacon.png)

## Запуск Beacon

В настольной [песочнице Beacon](client/examples/README.md) можно редактировать весь остров. Код на Rust создаёт рельеф, деревья и парусник, а [модель маяка](client/examples/sandbox/beacon.voxb) встраивается при компиляции. После сборки песочница работает без интернета, сервера и базы данных.

Нужны Rust stable с Cargo (редакция 2024), компиляторы C/C++, CMake и pkg-config. На Linux установите драйвер Vulkan или OpenGL, заголовки ALSA, xkbcommon и X11 или Wayland.

<details>
<summary>Пакеты для Ubuntu и Debian</summary>

```sh
sudo apt install build-essential cmake pkg-config libasound2-dev libxkbcommon-dev libx11-dev libwayland-dev
```
</details>

```sh
git clone https://github.com/Be4Die/voxel-engine.git
cd voxel-engine
cargo run --locked --release -p engine-client --example sandbox
```

Попробуйте удлинить причал. Нажмите **5**, чтобы выбрать дерево, наведите курсор на торец причала и нажмите **правую кнопку мыши**. Появится новый блок. Нажмите **Z**, чтобы отменить правку. Изменения хранятся в памяти до сброса сцены или выхода.

| Действие | Управление |
| --- | --- |
| Вращать камеру | Перетаскивание средней кнопкой мыши или стрелки |
| Перемещать камеру / менять масштаб | WASD / колесо |
| Удалить / поставить блок | ЛКМ / ПКМ |
| Выбрать материал | 1–9 |
| Отменить / сбросить сцену / выйти | Z / R / Esc |

## Устройство движка

| Пакет | Назначение |
| --- | --- |
| [engine-core](core/src/lib.rs) | Чанки, сжатие RLE, модели VOXB, размещение структур, трассировка лучей и столкновения AABB |
| [engine-client](client/src/lib.rs) | Объединение граней, отрисовка экземпляров, тени, вода, частицы, интерфейс, интерполяция и звук |
| [engine-server](server/src/lib.rs) | Чтение регионов по индексу, двухслойное хранилище SQLite, WebSocket и опциональный TLS |
| [engine-relay](docs/relay.ru.md) | Самостоятельная служба для игры по приглашению. Соединяет два исходящих WebSocket |
| [engine-editor](editor/README.md) | Локальный редактор моделей, кадров анимации, иконок PNG и справочников JSON |

Игра задаёт материалы, правила столкновений, цикл симуляции и репликацию. При чтении мира сервер сначала ищет колонку в слое изменений, затем в базовом слое. Группа записей становится видна после фиксации транзакции.

### От правки блока до кадра

Колонка `Chunk<16, 3>` состоит из трёх секций по 16³ вокселей. Её размер — 16 × 48 × 16. Правка на верхней границе секции может изменить видимость грани в соседней секции. В этом примере маска `0b011` показывает, что нужно обновить две нижние секции.

```rust
use engine_core::chunk::Chunk;

fn main() {
    let mut column = Chunk::<16, 3>::default();
    column.set(4, 15, 8, 5);
    assert_eq!(column.get(4, 15, 8), 5);
    assert_eq!(column.take_dirty(), 0b011);
    assert_eq!(column.dirty_mask(), 0);
}
```

Проследить путь правки можно в исходниках. Сначала клиент [находит блок под курсором](client/examples/sandbox/desktop.rs). Песочница [меняет остров и отмечает соседние колонки](client/examples/sandbox/island.rs), затем клиент [перестраивает геометрию](client/src/mesh.rs) и [отправляет её на GPU](client/src/render.rs).

[Технические заметки](docs/technical.ru.md) описывают форматы вершин, преобразования моделей, отрисовку травы и воды, профилирование GPU и сетевые очереди.

## Редактор ресурсов

Запустите [редактор](editor/README.md) на временной копии модели из корня репозитория. **Сохранение и удаление меняют файлы прямо в выбранной папке.**

```sh
work=$(mktemp -d)
cp client/examples/sandbox/beacon.voxb "$work/"
cargo run --locked --release -p engine-editor -- "$work" 8081
```

Откройте [127.0.0.1:8081](http://127.0.0.1:8081/) в браузере с WebGL и выберите **3D Voxel Editor → beacon.voxb**. Редактор и песочница используют разные палитры для одних и тех же номеров материалов. Чтобы увидеть изменения на острове, скопируйте сохранённую модель обратно в `client/examples/sandbox/beacon.voxb` и повторите команду запуска Beacon.

![Модель маяка в редакторе Voxel Asset Studio](docs/images/editor.png)

## Сборка и проверки

```sh
cargo build --locked --release --workspace
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace --all-targets
```

Для **графических тестов** нужен совместимый адаптер даже при запуске без окна. Команда `--capture` рисует сцену, добавляет блок, отменяет правку и сравнивает результат с исходным кадром по пикселям. Снимок сохраняется в новый файл PPM размером 960 × 640. Существующий файл команда не заменяет.

```sh
cargo run --locked --release -p engine-client --example sandbox -- --capture target/beacon.ppm
cargo test --locked -p engine-client --lib -- --ignored
cargo test --locked -p engine-client --test water -- --ignored
cargo test --locked -p engine-client --example sandbox -- --ignored
```

Под **WebAssembly** собирается клиентская библиотека. Для браузеров есть упрощённый рендерер WebGL 1. Песочница и HTTP-сервис редактора запускаются локально как нативные приложения.

```sh
rustup target add wasm32-unknown-unknown
cargo check --locked -p engine-client --target wasm32-unknown-unknown
```

## Лицензия

Общая лицензия для движка пока не выбрана. На включённые в редактор Three.js и OrbitControls распространяется их [лицензия MIT](editor/static/vendor/LICENSE).
