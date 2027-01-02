# TSR

Торрент-сервер для просмотра: добавьте раздачу и смотрите сразу, на телевизоре, телефоне или в браузере.
Ждать, пока она скачается, не нужно.

![Настройки TSR](docs/images/settings.png)

TSR понимает API [TorrServer](https://github.com/YouROK/TorrServer), поэтому подходит для Lampa, TorrServe, VLC и
PotPlayer. Внутри он написан заново на Rust.

- **Лёгкий.** Один файл без зависимостей, сжатый образ - около 4 МБ. При просмотре на 8 МиБ/с тратит почти в 7 раз
  меньше процессора, чем TorrServer, и занимает 72 МиБ памяти против 251: [замеры](docs/performance.md).
- **Хватает роутера.** Фильм в 40 Мбит/с занимает пятую часть одного ядра Cortex-A53.
- **Ищет торренты и постеры.** Через Jackett, Prowlarr и TMDB, прямо в веб-интерфейсе. Там же
  [статистика](docs/clients.md#статистика) с графиками, а числа из неё берёт и Prometheus.
- **Бережёт диск.** Видео идёт через оперативную память. Понравилось - скачайте раздачу в папку или в S3 и смотрите,
  не дожидаясь конца.
- **Помнит, где вы остановились.** Начали в Lampa на телевизоре, продолжили в браузере.
- **Играет в браузере или в вашем плеере.** Субтитры из раздачи, следующая серия, Infuse, VLC, IINA и PotPlayer в одно
  нажатие.
- **Находит пиров.** Трекеры, DHT, обмен между пирами, uTP, IPv6 и шифрование, если провайдер замедляет торренты.
- **Ставится куда угодно.** Linux (x86_64, ARM64, ARMv7), Windows, macOS, Synology, Docker и Kubernetes.

| Тёмная тема | На телефоне |
|---|---|
| ![Список раздач в тёмной теме](docs/images/dark.png) | <img src="docs/images/phone.png" width="260" alt="Настройки сети на телефоне"> |

## Попробовать

```sh
docker run -d --name tsr -p 8090:8090 -v tsr:/data -e TSR_AUTH=имя:пароль ghcr.io/janeblower/tsr
```

Откройте `http://IP-машины:8090` и вставьте магнит. Этот же адрес, имя и пароль укажите в Lampa или TorrServe.
Без Docker возьмите файл из [выпусков](https://github.com/janeblower/tsr/releases): [как установить](docs/install.md).

## Документация

- [Установка](docs/install.md): Linux, Windows, macOS, [Docker и Kubernetes](deploy/README.md), [Synology](dist/synology/README.md)
- [Веб-интерфейс и плееры](docs/clients.md): Lampa, TorrServe, VLC, PotPlayer,
  [`ffprobe` для JacRed](docs/clients.md#сведения-о-дорожках)
- [Настройки](docs/settings.md): все переменные и флаги, шифрование, IPv6
- [Пароль и HTTPS](docs/security.md)
- [Скачивание и раздача](docs/downloads.md): папка, S3
- [Быстродействие](docs/performance.md): сравнение с другими серверами
- [Ограничения](docs/limits.md)
- [Сборка](docs/building.md)
- [Как помочь проекту](CONTRIBUTING.md)

## Лицензия

GPL-3.0-or-later. Происхождение заимствованного кода - в `NOTICE`.
