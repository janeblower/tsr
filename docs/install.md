# Установка

Готовые файлы лежат в [выпусках](https://github.com/janeblower/tsr/releases). Собрать самому: [building.md](building.md).

| Куда | Что взять | Как |
|---|---|---|
| Linux | `tsr-linux-x86_64`, `-aarch64` или `-armv7` | служба systemd, ниже |
| Docker, Kubernetes | образ `ghcr.io/janeblower/tsr`, amd64 и arm64 | [deploy/README.md](../deploy/README.md) |
| Synology, DSM 7 | `tsr-synology-*.spk` | [dist/synology/README.md](../dist/synology/README.md) |
| Windows | `tsr-windows-x86_64.zip` | ниже |

## Linux

```sh
curl -fLO https://github.com/janeblower/tsr/releases/latest/download/tsr-linux-x86_64
curl -fLO https://github.com/janeblower/tsr/releases/latest/download/tsr.service
sudo install -m 755 tsr-linux-x86_64 /usr/local/bin/tsr
sudo mkdir -p /etc/tsr
sudo sh -c "umask 077; cat > /etc/tsr/accounts"     # введите имя:пароль, Enter и Ctrl+D
sudo install -m 644 tsr.service /etc/systemd/system/
sudo systemctl daemon-reload
sudo systemctl enable --now tsr
```

Сервер ответит на `http://IP-сервера:8090`, журнал - `journalctl -u tsr`. Служба работает от
временного пользователя без прав, пишет только в `/var/lib/tsr`. Другие флаги задают через
`sudo systemctl edit tsr`: пустая строка `ExecStart=`, под ней своя. Скачанное лежит в
`/var/lib/tsr/downloads` и видно только службе. Чтобы качать в свою папку, запустите службу от её владельца:

```ini
[Service]
DynamicUser=no
User=ИМЯ
ReadWritePaths=/srv/video
UMask=0022
ExecStart=
ExecStart=/usr/local/bin/tsr --listen 0.0.0.0:8090 --auth @%d/accounts --dir %S/tsr --downloads /srv/video
```

## Windows

Распакуйте архив в свою папку и запустите в ней `tsr.exe`: интерфейс откроется на `http://127.0.0.1:8090`,
Ctrl+C останавливает сервер. Чтобы пустить телевизор, в «Настройки - Доступ» задайте имя и пароль и адрес
сервера `0.0.0.0:8090`, сохраните и разрешите сервер в брандмауэре Windows. Раздачи и настройки
лежат рядом, в папке `torrents`, скачанное - в `downloads`. Установщика и службы нет.

## В домашней сети

Сервер с внешним адресом [объявляет о себе](settings.md#объявление-в-домашней-сети): приложения, которые ищут TorrServer в
сети, увидят его сами. Если на машине включён брандмауэр, откройте в нём и UDP 5353. В Docker и Kubernetes для этого
[нужна сеть хоста](../deploy/README.md#объявление-в-домашней-сети). Служба systemd из версии 0.8.0 и старше объявить себя не
может и пишет об этом в журнал: вместе с программой замените и `tsr.service`.

## Запуск без установки

Только для этой машины, без пароля:

```sh
./tsr
curl -d '{"action":"add","link":"magnet:?xt=urn:btih:ХЕШ","save_to_db":true}' http://127.0.0.1:8090/torrents
curl -F save=1 -F file=@film.torrent http://127.0.0.1:8090/torrent/upload
```

Для домашней сети:

```sh
(umask 077; echo 'имя:пароль' > accounts)
./tsr --listen 0.0.0.0:8090 --auth @accounts --dir /home/me/tsr
```

Ctrl+C или SIGTERM останавливают сервер за две секунды: за это время трекеры узнают, что он ушёл.
