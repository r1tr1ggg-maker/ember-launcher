# Ember
Tauri, а не Electron: использует системный WebView2 вместо встроенного Chromium.
Установщик и расход памяти получаются в разы меньше.

## Структура
    src-tauri/src/main.rs   ядро: загрузки, Java, Fabric, моды, запуск
    ui/index.html           интерфейс и обновление
    server/worker.js        скины и плащи (Yggdrasil API)
    данные: %APPDATA%\com.example.ember\{java,libraries,assets,versions,instances/<версия>,meta}

## Схемы
- Загрузка: манифест -> Java (Adoptium, SHA-256) -> клиент, библиотеки, ассеты (SHA-1, других Mojang не даёт)
  -> Fabric -> моды Modrinth (SHA-512). 6 потоков, 4 попытки, кэш по хэшу.
- Обновление: тег -> сборка -> setup.exe + подпись + latest.json в GitHub Releases -> плашка «Обновить».
- Скины: лаунчер -> Worker -> R2; игра читает их через authlib-injector.

## Сборка
1. Rust (MSVC), Node.js, `npm i`
2. `npx tauri icon logo.png`
3. `npx tauri signer generate -w ember.key`: публичный ключ в tauri.conf.json
4. PowerShell: `$env:TAURI_SIGNING_PRIVATE_KEY="путь\ember.key"; $env:TAURI_SIGNING_PRIVATE_KEY_PASSWORD="пароль"; npm run build`
5. Результат: src-tauri/target/release/bundle/nsis/
6. В релиз положить setup.exe и latest.json:
   {"version":"0.1.1","platforms":{"windows-x86_64":{"url":"<ссылка на setup.exe>","signature":"<содержимое .sig>"}}}

## Сервер скинов
    openssl genrsa -out k.pem 4096
    openssl pkcs8 -topk8 -nocrypt -in k.pem -outform DER | base64 -w0   # PRIVATE_KEY
    openssl rsa -in k.pem -pubout                                      # PUBLIC_KEY
wrangler.toml: main="server/worker.js", R2 binding DATA, KV binding SESSIONS; секреты через `wrangler secret put`.
Адрес Worker впишите в константу API (main.rs).

Чтобы игроки видели друг друга, сервер Minecraft запускается так:
    java -javaagent:authlib-injector.jar=https://ваш.workers.dev -jar server.jar
    server.properties: online-mode=true, enforce-secure-profile=false
На чужих серверах эти скины не видны. Игрокам нужна законная копия Minecraft.
