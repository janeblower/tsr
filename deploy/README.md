# TSR в контейнере

Образ - один статический файл без оболочки, amd64 и arm64. Пишет только в `/data`: там список раздач, `config.json`
и скачанное, в папке `downloads`.

## Docker Compose

```sh
git clone https://github.com/janeblower/tsr && cd tsr/deploy
(umask 077; printf 'PUID=%s\nPGID=%s\n' "$(id -u)" "$(id -g)" > .env)
cat >> .env <<'END'
TSR_AUTH='имя:пароль'
END
docker compose up -d      # готовый образ; собрать свой: docker compose up -d --build
```

Сервер ответит на `http://IP-машины:8090`, всё своё он хранит в `deploy/data`.

- **Обновить:** `git pull && docker compose pull && docker compose up -d`. Без `pull` останется образ, который уже скачан.
- **Без клона** хватит одного `compose.yaml`, но папку `data` рядом с ним создайте до запуска: созданная самим Docker
  принадлежит root.
- **Права.** `PUID` и `PGID` - владелец папки `data`, он же должен владеть и другими подключёнными папками. Если сервер не
  может писать, он скажет об этом в `docker compose logs` и назовёт обоих. В Docker без root и в Podman владельцу обычно
  соответствует `PUID=0`, `PGID=0`.
- **Порт 8090 занят:** `PORT=8091` в `.env`.
- **Скачанное в другую папку.** Рядом с `compose.yaml` положите `compose.override.yaml`; правка в самом `compose.yaml` помешает
  `git pull`. До запуска выполните `mkdir -p data/downloads`: иначе её создаст Docker, от root, и без этой строки скачивать
  станет некуда.

  ```yaml
  services: { tsr: { volumes: ["/srv/video:/data/downloads"] } }
  ```
- **[Сведения о дорожках](../docs/clients.md#сведения-о-дорожках).** Нужен `ffprobe`, собранный статически: библиотек в образе
  нет. Такой, на 150 МБ, есть в образе `mwader/static-ffmpeg`. Возьмите его оттуда и подключите в `compose.override.yaml`:

  ```sh
  docker create --name ffmpeg mwader/static-ffmpeg && docker cp ffmpeg:/ffprobe . && docker rm ffmpeg
  ```

  ```yaml
  services: { tsr: { volumes: ["./ffprobe:/ffprobe:ro"] } }
  ```
- **Собрать образ отдельно:** `docker build -t tsr .` в корне репозитория. Rust и Node не нужны, нужен BuildKit: он включён в
  Docker с версии 23.

## Настройки

Их меняют в веб-интерфейсе, лежат они в `/data/config.json`. Любую можно задать и переменной, она важнее файла:
[все переменные](../docs/settings.md). Заданное переменной в интерфейсе меняется только до перезапуска.

- Изменили `.env` - выполните `docker compose up -d`: `docker compose restart` его не перечитывает.
- В `.env` пишите значение в одинарных кавычках: иначе пропадёт всё, что похоже на `$ИМЯ`, и всё после пробела с `#`. Апостроф
  внутри - `\'`. Прямо в `compose.yaml` знак `$` пишется дважды.
- Из `.env` до сервера доходит то, что названо в `environment`. В примере там все настройки, кроме адресов и папок.
- Без пароля сервер на внешнем адресе не запустится. Если сети доверяете, напишите в `.env` две строки, `TSR_AUTH=` и
  `TSR_NO_AUTH=true`: тогда раздачи и настройки, в том числе папку загрузок и сам пароль, изменит любой, кто достучится до
  порта. Пароль, который вы зададите в интерфейсе, пропадёт с перезапуском, пока эти строки на месте.
- Ключ S3 можно держать в файле: `TSR_S3_SECRET_KEY='@/data/s3'`. Так же и пароли, если их несколько: `TSR_AUTH='@/data/accounts'`,
  `имя:пароль` на строке.

## Объявление в домашней сети

Приложения, которые [ищут сервер в сети](../docs/settings.md#объявление-в-домашней-сети), контейнер не увидят: объявление не
выходит из сети Docker или кластера. Адрес, введённый руками, работает как обычно. Чтобы находили и сами, дайте контейнеру
сеть хоста, если тот стоит дома и на Linux. В Docker это `compose.override.yaml`:

```yaml
services: { tsr: { network_mode: host, ports: !reset [] } }
```

`PORT` тогда не действует: сервер займёт 8090 на самой машине. Другой порт - `environment: { TSR_LISTEN: "0.0.0.0:8091" }`
там же. В `docker run` вместо `-p 8090:8090` пишут `--network host`.

В Kubernetes это `hostNetwork: true` у пода. В чарте такого значения нет, а правка руками держится до следующего `helm
upgrade`:

```sh
kubectl patch deployment tsr -p '{"spec":{"template":{"spec":{"hostNetwork":true}}}}'
```

Объявление получит только сеть, в которой стоит узел с подом. Если оно не нужно, выключите: `TSR_MDNS=false`.

## Порт для пиров

Нужен, только если вы [открываете его на роутере](../docs/settings.md#порт-для-пиров). В `.env` напишите `TSR_PEER_PORT=50000`,
а в `compose.override.yaml` опубликуйте его под тем же номером, иначе трекеры узнают не тот:

```yaml
services: { tsr: { ports: ["50000:50000/tcp", "50000:50000/udp"] } }
```

В чарте это `peers.port`: появится ещё один `Service` вида `LoadBalancer` с TCP и UDP, на его адрес и пробросьте порт. В
веб-интерфейсе порт тогда меняется только до перезапуска.

С сетью хоста публиковать нечего. Docker без root подменяет адреса пиров своим, и сервер их не примет: там тоже нужна
сеть хоста.

## Перенос с 0.4.0 и старше

Раньше пример хранил данные в томе, а пароль и настройки - в файлах `accounts` и `tsr.json`. Из папки `deploy`:

```sh
docker compose stop                      # до git pull; свои правки в compose.yaml сохраните
sudo cat accounts                        # понадобится ниже; если имён несколько, см. «Настройки»
install -m 600 tsr.json ~/tsr.json && git checkout compose.yaml tsr.json
git pull
docker run --rm -v deploy_data:/from:ro -v ./data:/to debian:stable-slim \
  sh -c "cp -a /from/. /to/ && chown -R $(id -u):$(id -g) /to"
mv ~/tsr.json data/config.json
(umask 077; printf 'PUID=%s\nPGID=%s\n' "$(id -u)" "$(id -g)" > .env)
cat >> .env <<'END'
TSR_AUTH='имя:пароль'
END
docker compose pull && docker compose up -d && sudo rm accounts
```

`deploy_data` - имя тома, проверьте его в `docker volume ls`. Том остаётся целым: когда всё проверите, `docker volume rm
deploy_data`. Не берите для копирования `alpine`: он теряет доли секунды у времени файлов, и сервер перечитает всё
скачанное. Если `git pull` уже сделан, старый контейнер остановит `docker compose -p deploy down`. Папку, которая была
подключена в `/data/downloads`, верните через `compose.override.yaml` и отдайте новому владельцу.

## Kubernetes

Чарт Helm лежит в `helm`, все значения с пояснениями - в [helm/values.yaml](helm/values.yaml).

```yaml
# values.yaml; файл с паролем не кладите в git
auth:
  accounts: "имя:пароль"
config:
  cache: 128
```

```sh
helm upgrade --install tsr deploy/helm -f values.yaml
kubectl port-forward service/tsr 8090
```

- Телевизору и плеерам нужен адрес снаружи кластера: `service.type: LoadBalancer` или Gateway API.
- Изменённое в интерфейсе действует, пока под не перезапустится, а это бывает и без вас. Чтобы оставалось, задайте
  `persistence.config: true`: файл будет на томе, `/data/config.json`. Сервер тогда не видит `config` из values и в
  первый раз запустится с настройками по умолчанию: задайте свои в интерфейсе. Пароль и `env` действуют как раньше.
- Память считается от `config.cache` или `TSR_CACHE` в `env`: запрос - на 32 МиБ больше, предел - на 128. С
  `persistence.config` тоже: прежде чем увеличить кэш в интерфейсе, увеличьте `config.cache`.
- Для [сведений о дорожках](../docs/clients.md#сведения-о-дорожках) задайте `ffprobe.image: mwader/static-ffmpeg:9.1-1`. Нужен
  Kubernetes 1.35 или новее. Предел памяти станет больше ещё на 512 МиБ: четырём `ffprobe` на фильмах в 4K столько и нужно.
- Скачанное ложится на тот же том. Для него можно дать свой, `persistence.downloads`; писать туда должен пользователь
  `65532`, для NFS это настраивают на самом NAS. Новый том закроет скачанное раньше. Оно цело: перенесите его туда или
  уберите `persistence.downloads`. Если убрать его потом, на основном томе может остаться папка
  `downloads` от root, и скачивать станет некуда: задайте другую, `config.downloads: /data/video`.
  `persistence.size` выбирайте сразу: растёт потом не всякий том.
- Секретный ключ S3, ключи TMDB и индексаторов передают через `env` из своего Secret: `TSR_S3_SECRET_KEY`,
  `TSR_TMDB_KEY`, `TSR_TORZNAB_KEY`. В `config` чарт их не примет.
- Обновляйте с `--rollback-on-failure` (в Helm 3 - `--atomic`): если под не запустится, вернётся прежняя установка. С
  `LoadBalancer`, которому не выдают адрес, этот флаг не годится. Перед возвратом на старую версию с
  `persistence.config` уберите настройки, которых она не знает. Для 0.4.0 это `log`: `PUT /api/settings` с `{"log": null}`.
- Если в кластере только IPv6: `env: [{name: TSR_LISTEN, value: "[::]:8090"}]`.
- Реплика одна: две не могут делить `/data`.
- `helm uninstall` не удаляет том с раздачами: `kubectl delete pvc tsr`.

Маршрут к готовому Gateway, нужен Gateway API 1.2 или новее:

```yaml
httpRoute:
  enabled: true
  parentRefs:
    - name: my-gateway
      sectionName: https
  hostnames: [tsr.example.com]
```
