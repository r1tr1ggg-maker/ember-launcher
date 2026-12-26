#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
use futures_util::{stream, StreamExt, TryStreamExt};
use serde_json::{json, Value};
use sha2::Digest;
use std::{fs, io::Write, path::{Path, PathBuf}, process::Command, time::Duration};
use tauri::{AppHandle, Emitter, Manager};

const API: &str = "https://sweet-moon-a832.r1tr1ggg.workers.dev"; // ваш Worker
const MANIFEST: &str = "https://piston-meta.mojang.com/mc/game/version_manifest_v2.json";
type R<T> = Result<T, String>;
fn e<E: ToString>(x: E) -> String { x.to_string() }
fn s(v: &Value) -> String { v.as_str().unwrap_or_default().to_string() }
fn arr(v: &Value) -> Vec<Value> { v.as_array().cloned().unwrap_or_default() }
fn http() -> reqwest::Client {
    reqwest::Client::builder().user_agent("mira/0.1")
        .connect_timeout(Duration::from_secs(15)).read_timeout(Duration::from_secs(30)).build().unwrap()
}
fn status(a: &AppHandle, text: &str, pct: usize) { let _ = a.emit("progress", json!({"text":text,"pct":pct})); }

// Алгоритм по длине хэша: SHA-1 (Mojang), SHA-256 (Java, authlib), SHA-512 (Modrinth)
fn matches(data: &[u8], hash: &str) -> bool {
    fn hex(b: &[u8]) -> String { b.iter().map(|x| format!("{x:02x}")).collect() }
    let got = match hash.len() {
        40 => hex(&sha1::Sha1::digest(data)),
        64 => hex(&sha2::Sha256::digest(data)),
        128 => hex(&sha2::Sha512::digest(data)),
        _ => return false,
    };
    got.eq_ignore_ascii_case(hash)
}

/// Кэш + проверка хэша + 4 попытки + атомарная запись
async fn fetch(c: reqwest::Client, url: String, path: PathBuf, hash: String) -> R<()> {
    if fs::read(&path).map(|d| matches(&d, &hash)).unwrap_or(false) { return Ok(()); }
    fs::create_dir_all(path.parent().ok_or("bad path")?).map_err(e)?;
    let mut last = String::new();
    for n in 0..4u64 {
        let res: R<()> = async {
            let data = c.get(&url).send().await.map_err(e)?.error_for_status().map_err(e)?.bytes().await.map_err(e)?;
            if !matches(&data, &hash) { return Err("hash".into()); }
            let tmp = path.with_extension("part");
            tokio::fs::write(&tmp, &data).await.map_err(e)?;
            tokio::fs::rename(&tmp, &path).await.map_err(e)
        }.await;
        match res { Ok(()) => return Ok(()), Err(x) => last = x }
        tokio::time::sleep(Duration::from_secs(1 << n)).await;
    }
    Err(format!("{url}: {last}"))
}
async fn get_json(c: &reqwest::Client, url: &str) -> R<Value> {
    c.get(url).send().await.map_err(e)?.error_for_status().map_err(e)?.json().await.map_err(e)
}
/// JSON с кэшем на диске (повторный запуск без сети)
async fn cached(c: &reqwest::Client, url: &str, path: PathBuf) -> R<Value> {
    match get_json(c, url).await {
        Ok(v) => { fs::create_dir_all(path.parent().ok_or("bad path")?).map_err(e)?; fs::write(&path, v.to_string()).map_err(e)?; Ok(v) }
        Err(x) => fs::read(&path).ok().and_then(|d| serde_json::from_slice(&d).ok()).ok_or(x),
    }
}

/// Свежий релиз мода ровно под эту версию Minecraft (None, если такого нет)
async fn modrinth(c: &reqwest::Client, root: &Path, slug: &str, mc: &str) -> R<Option<Value>> {
    let url = format!("https://api.modrinth.com/v2/project/{slug}/version?loaders=%5B%22fabric%22%5D&game_versions=%5B%22{mc}%22%5D");
    let list = arr(&cached(c, &url, root.join(format!("meta/{slug}-{mc}.json"))).await?);
    Ok(list.iter().find(|v| v["version_type"] == "release").or(list.first()).cloned())
}

async fn java(a: &AppHandle, c: &reqwest::Client, root: &Path, major: u64) -> R<PathBuf> {
    let major = if major == 16 { 17 } else { major };
    let dir = root.join(format!("java/{major}"));
    let find = || fs::read_dir(&dir).ok()?.flatten().map(|d| d.path().join("bin/javaw.exe")).find(|p| p.exists());
    if let Some(j) = find() { if ok_java(&j, major) { return Ok(j); } }
    status(a, &format!("java_get|{major}"), 10);
    let v = get_json(c, &format!("https://api.adoptium.net/v3/assets/latest/{major}/hotspot?architecture=x64&image_type=jre&os=windows&vendor=eclipse")).await?;
    let p = &v[0]["binary"]["package"];
    let zip_path = root.join(format!("cache/java{major}.zip"));
    fetch(c.clone(), s(&p["link"]), zip_path.clone(), s(&p["checksum"])).await?;
    status(a, "java_unzip", 20);
    let _ = fs::remove_dir_all(&dir);
    zip::ZipArchive::new(fs::File::open(zip_path).map_err(e)?).map_err(e)?.extract(&dir).map_err(e)?;
    find().filter(|j| ok_java(j, major)).ok_or("java_bad".into())
}

fn allowed(lib: &Value) -> bool {
    let name = s(&lib["name"]);
    if name.ends_with("-arm64") || name.ends_with("-x86") { return false; }
    let Some(rules) = lib["rules"].as_array() else { return true };
    let mut ok = false;
    for r in rules {
        if r["os"]["name"].as_str().map_or(true, |n| n == "windows") && r["os"]["arch"].is_null() { ok = r["action"] == "allow"; }
    }
    ok
}
fn maven(name: &str) -> String {
    let p: Vec<&str> = name.split(':').collect();
    let cl = p.get(3).map(|x| format!("-{x}")).unwrap_or_default();
    format!("{}/{}/{}/{}-{}{cl}.jar", p[0].replace('.', "/"), p[1], p[2], p[1], p[2])
}

#[tauri::command]
async fn versions() -> R<Vec<(String, bool)>> {
    // пара: версия и есть ли под неё Sodium Extra
    // только релизы, под которые есть Sodium для Fabric
    let c = http();
    let sodium = get_json(&c, "https://api.modrinth.com/v2/project/sodium/version?loaders=%5B%22fabric%22%5D").await?;
    let extra = get_json(&c, "https://api.modrinth.com/v2/project/sodium-extra/version?loaders=%5B%22fabric%22%5D").await?;
    let set = |x: &Value| -> std::collections::HashSet<String> { arr(x).iter().flat_map(|v| arr(&v["game_versions"])).map(|v| s(&v)).collect() };
    let (ok, plus) = (set(&sodium), set(&extra));
    Ok(arr(&get_json(&c, MANIFEST).await?["versions"]).iter()
        .filter(|v| v["type"] == "release").map(|v| s(&v["id"])).filter(|id| ok.contains(id)).map(|id| { let p = plus.contains(&id); (id, p) }).collect())
}
#[tauri::command]
fn auto_ram() -> u64 {
    let mut sys = sysinfo::System::new();
    sys.refresh_memory();
    (sys.total_memory() / 1_048_576 / 4 / 512 * 512).clamp(1024, 4096)
}
fn token(a: &AppHandle) -> R<String> {
    let dir = a.path().app_data_dir().map_err(e)?;
    fs::create_dir_all(&dir).map_err(e)?;
    let f = dir.join("token");
    if let Ok(t) = fs::read_to_string(&f) { return Ok(t); }
    let t = uuid::Uuid::new_v4().simple().to_string();
    fs::write(f, &t).map_err(e)?;
    Ok(t)
}
async fn register(a: &AppHandle, c: &reqwest::Client, nick: &str) -> R<()> {
    if nick.len() < 3 || nick.len() > 16 || !nick.chars().all(|x| x.is_ascii_alphanumeric() || x == '_') {
        return Err("nick_bad".into());
    }
    c.post(format!("{API}/register/{nick}")).bearer_auth(token(a)?).send().await.map_err(e)?
        .error_for_status().map_err(|x| format!("nick_taken|{x}"))?;
    Ok(())
}
#[tauri::command]
async fn upload(app: AppHandle, nick: String, kind: String, data: Vec<u8>) -> R<()> {
    let c = http();
    register(&app, &c, &nick).await?;
    c.put(format!("{API}/texture/{nick}/{kind}")).bearer_auth(token(&app)?).body(data).send().await.map_err(e)?
        .error_for_status().map_err(e)?;
    Ok(())
}

const LOW: [(&str, &str); 12] = [("renderDistance", "6"), ("simulationDistance", "5"), ("graphicsMode", "0"), ("ao", "false"),
    ("renderClouds", "\"false\""), ("particles", "2"), ("entityShadows", "false"), ("biomeBlendRadius", "0"),
    ("mipmapLevels", "0"), ("maxFps", "60"), ("enableVsync", "false"), ("entityDistanceScaling", "0.75")];
/// Включает низкие настройки; при выключении возвращает прежние
fn low_graphics(game: &Path, on: bool) -> R<()> {
    let (file, backup) = (game.join("options.txt"), game.join("options.normal.txt"));
    if !on && !backup.exists() { return Ok(()); }
    let now = fs::read_to_string(&file).unwrap_or_default();
    if on && !backup.exists() { fs::write(&backup, &now).map_err(e)?; }
    let ours = |l: &str| LOW.iter().any(|(k, _)| l.split_once(':').map_or(false, |(a, _)| a == *k));
    let mut lines: Vec<String> = now.lines().filter(|l| !ours(l)).map(String::from).collect();
    if on {
        lines.extend(LOW.iter().map(|(k, v)| format!("{k}:{v}")));
    } else {
        lines.extend(fs::read_to_string(&backup).map_err(e)?.lines().filter(|l| ours(l)).map(String::from));
    }
    fs::write(&file, lines.join("\n")).map_err(e)?;
    if !on { fs::remove_file(backup).map_err(e)?; }
    Ok(())
}

#[tauri::command]
async fn play(app: AppHandle, version: String, nick: String, ram: u64, dir: String, lang: String, low: bool) -> R<()> {
    let c = http();
    let root = if dir.is_empty() { app.path().app_data_dir().map_err(e)? } else { PathBuf::from(dir) };
    let game = root.join("instances").join(&version);
    let (libdir, assets, natives) = (root.join("libraries"), root.join("assets"), game.join("natives"));
    fs::create_dir_all(&natives).map_err(e)?;
    // язык игры и модов задаётся один раз, дальше выбор игрока не трогаем
    let mark = game.join("lang-set");
    if !mark.exists() {
        let code = match lang.as_str() { "uk" => "uk_ua", "pl" => "pl_pl", _ => "ru_ru" };
        let line = format!("lang:{code}");
        let file = game.join("options.txt");
        let old = fs::read_to_string(&file).unwrap_or_default();
        let mut lines: Vec<&str> = old.lines().filter(|l| !l.starts_with("lang:")).collect();
        lines.push(&line);
        fs::write(&file, lines.join("\n")).map_err(e)?;
        fs::write(mark, code).map_err(e)?;
    }
    low_graphics(&game, low)?;
    if !Path::new(r"C:\Windows\System32\vcruntime140.dll").exists() {
        status(&app, "vc", 0);
    }
    // Скины необязательны: без сервера игра всё равно запустится
    // authlib-injector роняет игру, если сервер не отвечает: проверяем заранее
    let skins = match register(&app, &c, &nick).await {
        Ok(()) => c.get(API).header("user-agent", "Mozilla/5.0 Java/21").send().await
            .and_then(|r| r.error_for_status()).map(|_| ()).map_err(e),
        Err(x) => Err(x),
    };

    status(&app, "reading", 5);
    let man = cached(&c, MANIFEST, root.join("meta/manifest.json")).await?;
    let entry = arr(&man["versions"]).into_iter().find(|v| v["id"] == version.as_str()).ok_or("no_version")?;
    let v = cached(&c, &s(&entry["url"]), root.join(format!("meta/{version}.json"))).await?;
    let javaw = java(&app, &c, &root, v["javaVersion"]["majorVersion"].as_u64().unwrap_or(8)).await?;

    let mut jobs: Vec<(String, PathBuf, String)> = vec![];
    let (mut cp, mut native_jars) = (vec![], vec![]);
    let client = root.join(format!("versions/{version}.jar"));
    jobs.push((s(&v["downloads"]["client"]["url"]), client.clone(), s(&v["downloads"]["client"]["sha1"])));
    for l in arr(&v["libraries"]).iter().filter(|l| allowed(l)) {
        let art = &l["downloads"]["artifact"];
        if !art.is_null() {
            let p = libdir.join(s(&art["path"]));
            cp.push(p.clone());
            jobs.push((s(&art["url"]), p, s(&art["sha1"])));
        }
        if let Some(k) = l["natives"]["windows"].as_str() {
            let n = &l["downloads"]["classifiers"][k.replace("${arch}", "64")];
            let p = libdir.join(s(&n["path"]));
            native_jars.push(p.clone());
            jobs.push((s(&n["url"]), p, s(&n["sha1"])));
        }
    }
    let ai = &v["assetIndex"];
    let index = cached(&c, &s(&ai["url"]), assets.join(format!("indexes/{}.json", s(&ai["id"])))).await?;
    for o in index["objects"].as_object().ok_or("no_assets")?.values() {
        let h = s(&o["hash"]);
        jobs.push((format!("https://resources.download.minecraft.net/{}/{h}", &h[..2]), assets.join(format!("objects/{}/{h}", &h[..2])), h));
    }

    let mut main_class = s(&v["mainClass"]);
    let mut extra_jvm: Vec<Value> = vec![];
    let meta = "https://meta.fabricmc.net/v2/versions/loader";
    let loaders = cached(&c, &format!("{meta}/{version}"), root.join(format!("meta/fabric-{version}.json"))).await.unwrap_or_default();
    let loader = loaders[0]["loader"]["version"].as_str();
    let sodium = match loader { Some(_) => modrinth(&c, &root, "sodium", &version).await?, None => None };
    let mods = game.join("mods");
    let list = game.join("managed-mods.txt");
    let old = fs::read_to_string(&list).unwrap_or_default();
    let mut new: Vec<String> = vec![];
    if let (Some(lv), Some(sodium)) = (loader, sodium) {
        let f = cached(&c, &format!("{meta}/{version}/{lv}/profile/json"), root.join(format!("meta/fabric-{version}-{lv}.json"))).await?;
        main_class = s(&f["mainClass"]);
        extra_jvm = arr(&f["arguments"]["jvm"]);
        for l in arr(&f["libraries"]) {
            let rel = maven(&s(&l["name"]));
            let url = format!("{}{rel}", s(&l["url"]));
            let p = libdir.join(&rel);
            let mut hash = l["sha256"].as_str().or(l["sha1"].as_str()).unwrap_or_default().to_string();
            if hash.is_empty() {
                let side = p.with_extension("sha1");
                hash = match fs::read_to_string(&side) {
                    Ok(h) => h,
                    Err(_) => c.get(format!("{url}.sha1")).send().await.map_err(e)?.error_for_status().map_err(e)?.text().await.map_err(e)?,
                };
                fs::create_dir_all(side.parent().ok_or("bad path")?).map_err(e)?;
                fs::write(side, &hash).map_err(e)?;
            }
            cp.push(p.clone());
            jobs.push((url, p, hash.trim().to_string()));
        }
        status(&app, "mods", 30);
        // Sodium -> Sodium Extra (+ Reese's); всё строго под точную версию игры
        let mut picked = vec![sodium];
        if let Some(extra) = modrinth(&c, &root, "sodium-extra", &version).await? {
            picked.push(extra);
            picked.extend(modrinth(&c, &root, "reeses-sodium-options", &version).await?);
        }
        for slug in ["fabric-api", "lithium", "ferrite-core"] {
            picked.extend(modrinth(&c, &root, slug, &version).await?);
        }
        for m in picked {
            let files = arr(&m["files"]);
            let Some(file) = files.iter().find(|x| x["primary"] == true).or(files.first()) else { continue };
            let name = s(&file["filename"]);
            jobs.push((s(&file["url"]), mods.join(&name), s(&file["hashes"]["sha512"])));
            new.push(name);
        }
    } else {
        return Err("no_sodium".into());
    }
    for o in old.lines().filter(|o| !new.iter().any(|n| n == o)) { let _ = fs::remove_file(mods.join(o)); }
    fs::write(list, new.join("\n")).map_err(e)?;

    let mut agent = None;
    if skins.is_ok() {
        let m = cached(&c, "https://authlib-injector.yushi.moe/artifact/latest.json", root.join("meta/authlib.json")).await?;
        let p = root.join("authlib-injector.jar");
        jobs.push((s(&m["download_url"]), p.clone(), s(&m["checksums"]["sha256"])));
        agent = Some(p);
    }

    // конфиг логов Mojang закрывает уязвимость Log4Shell на старых версиях
    let lg = &v["logging"]["client"];
    let mut log_arg = None;
    if !lg.is_null() {
        let p = assets.join("log_configs").join(s(&lg["file"]["id"]));
        jobs.push((s(&lg["file"]["url"]), p.clone(), s(&lg["file"]["sha1"])));
        log_arg = Some(s(&lg["argument"]).replace("${path}", &p.display().to_string()));
    }
    // одинаковые ассеты нельзя качать параллельно в один файл
    jobs.sort_by(|a, b| a.1.cmp(&b.1));
    jobs.dedup_by(|a, b| a.1 == b.1);
    // не возвращать оригинал поверх установленного фикса
    let fixed = fs::read_to_string(root.join("fixed.txt")).unwrap_or_default();
    jobs.retain(|j| !(j.1.exists() && fixed.lines().any(|l| Path::new(l) == j.1)));
    let total = jobs.len();
    let mut done = 0;
    let mut work = stream::iter(jobs).map(|(u, p, h)| fetch(c.clone(), u, p, h)).buffer_unordered(6);
    while work.try_next().await?.is_some() {
        done += 1;
        if done % 20 == 0 || done == total { status(&app, &format!("files|{done}|{total}"), 30 + done * 70 / total); }
    }
    for jar in native_jars {
        let mut z = zip::ZipArchive::new(fs::File::open(jar).map_err(e)?).map_err(e)?;
        for i in 0..z.len() {
            let mut f = z.by_index(i).map_err(e)?;
            let Some(n) = f.enclosed_name().filter(|n| n.extension().map_or(false, |x| x == "dll")) else { continue };
            let Some(base) = n.file_name() else { continue };
            std::io::copy(&mut f, &mut fs::File::create(natives.join(base)).map_err(e)?).map_err(e)?;
        }
    }

    // одна версия на библиотеку: Fabric идёт после ванильных и выигрывает
    let mut seen = std::collections::HashSet::new();
    cp.reverse();
    cp.retain(|p| {
        let ver = p.parent().and_then(|d| d.file_name()).map(|v| v.to_string_lossy().into_owned()).unwrap_or_default();
        let name = p.file_name().map(|f| f.to_string_lossy().replace(&ver, "")).unwrap_or_default();
        seen.insert((p.parent().and_then(|d| d.parent()).map(Path::to_path_buf), name))
    });
    cp.reverse();
    cp.push(client);
    let classpath = cp.iter().map(|p| p.display().to_string()).collect::<Vec<_>>().join(";");
    let uid = uuid::Builder::from_md5_bytes(md5::compute(format!("OfflinePlayer:{nick}")).0).into_uuid().simple().to_string();
    let sub = |a: &str| {
        [("auth_player_name", nick.clone()), ("version_name", version.clone()), ("game_directory", game.display().to_string()),
         ("assets_root", assets.display().to_string()), ("game_assets", assets.display().to_string()), ("assets_index_name", s(&ai["id"])),
         ("auth_uuid", uid.clone()), ("auth_access_token", token(&app).unwrap_or_default()), ("user_type", "mojang".into()),
         ("version_type", "release".into()), ("user_properties", "{}".into()), ("natives_directory", natives.display().to_string()),
         ("launcher_name", "mira".into()), ("launcher_version", "0.1".into()), ("classpath", classpath.clone()),
         ("library_directory", libdir.display().to_string()), ("classpath_separator", ";".into()), ("clientid", "0".into()), ("auth_xuid", "0".into())]
            .iter().fold(a.to_string(), |acc, (k, val)| acc.replace(&format!("${{{k}}}"), val))
    };
    let cpus = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(2);
    let jmaj = v["javaVersion"]["majorVersion"].as_u64().unwrap_or(8);
    let mut args = vec![format!("-Xms512M"), format!("-Xmx{ram}M")];
    if jmaj >= 21 && ram >= 4096 && cpus >= 8 {
        args.push("-XX:+UseZGC".into());
        if jmaj < 23 { args.push("-XX:+ZGenerational".into()); }
    } else {
        args.extend(["-XX:+UseG1GC".into(), "-XX:MaxGCPauseMillis=50".into()]);
    }
    if let Some(p) = agent {
        args.push("-Dhttp.agent=Mozilla/5.0".into());
        args.push(format!("-javaagent:{}={API}", p.display()));
    }
    args.extend(log_arg);
    // условные (объектные) аргументы пропускаются намеренно
    let mut jvm = arr(&v["arguments"]["jvm"]);
    if jvm.is_empty() { jvm = vec![json!("-Djava.library.path=${natives_directory}"), json!("-cp"), json!("${classpath}")]; }
    args.extend(jvm.iter().chain(&extra_jvm).filter_map(|x| x.as_str()).map(&sub));
    args.push(main_class);
    match v["minecraftArguments"].as_str() {
        Some(old) => args.extend(old.split_whitespace().map(&sub)),
        None => args.extend(arr(&v["arguments"]["game"]).iter().filter_map(|x| x.as_str()).map(&sub)),
    }
    if let Some(p) = cp.iter().find(|p| !p.is_file()) { return Err(format!("no_cp|{}", p.display())); }
    let path = game.join("latest-game.log");
    let mut log = fs::File::create(&path).map_err(e)?;
    writeln!(log, "[Mira] {version}, Java {jmaj}: {}, -Xmx{ram}M", javaw.display()).map_err(e)?;
    let mut child = Command::new(javaw).args(args).current_dir(&game)
        .stdout(log.try_clone().map_err(e)?).stderr(log).spawn().map_err(|x| format!("java_start|{x}"))?;
    status(&app, "checking", 100);
    for _ in 0..30 {
        tokio::time::sleep(Duration::from_millis(500)).await;
        if let Some(st) = child.try_wait().map_err(e)? { return Err(crash(st.code(), &path)); }
    }
    status(&app, if skins.is_ok() { "running" } else { "running_noskin" }, 100);
    std::thread::spawn(move || {
        if let Ok(st) = child.wait() {
            if !st.success() { status(&app, &crash(st.code(), &path), 0); }
        }
    });
    Ok(())
}

fn tail(path: &Path) -> String {
    let d = fs::read(path).unwrap_or_default();
    String::from_utf8_lossy(&d[d.len().saturating_sub(12000)..]).into_owned()
}
fn crash(code: Option<i32>, path: &Path) -> String {
    let log = tail(path);
    let known = [("UnsupportedClassVersionError", "r_java"), ("Could not reserve", "r_reserve"),
        ("OutOfMemoryError", "r_oom"), ("GLFW error", "r_gl"),
        ("Pixel format not accelerated", "r_pixel"), ("Incompatible mod", "r_mods"),
        ("UnsatisfiedLinkError", "r_native"), ("ClassNotFoundException", "r_cp"),
        ("Unrecognized VM option", "r_arg")];
    let why = known.iter().find(|k| log.contains(k.0)).map(|k| k.1.to_string())
        .or_else(|| log.lines().rev().find(|l| l.contains("Exception") || l.contains("Error")).map(|l| l.chars().take(160).collect()))
        .unwrap_or_else(|| "r_unknown".into());
    format!("crash|{}|{why}", code.map_or("?".into(), |c| c.to_string()))
}
fn ok_java(p: &Path, major: u64) -> bool {
    let Ok(o) = Command::new(p).args(["-XshowSettings:properties", "-version"]).output() else { return false };
    let t = String::from_utf8_lossy(&o.stderr);
    let v = if major == 8 { "1.8".to_string() } else { major.to_string() };
    o.status.success() && t.contains("sun.arch.data.model = 64") && t.contains(&format!("java.specification.version = {v}"))
}
fn root_of(app: &AppHandle, dir: &str) -> R<PathBuf> {
    if dir.is_empty() { app.path().app_data_dir().map_err(e) } else { Ok(PathBuf::from(dir)) }
}
#[tauri::command]
fn logs(app: AppHandle, version: String, dir: String) -> R<String> {
    Ok(tail(&root_of(&app, &dir)?.join("instances").join(version).join("latest-game.log")))
}
#[tauri::command]
fn open_dir(app: AppHandle, version: String, dir: String) -> R<()> {
    let p = root_of(&app, &dir)?.join("instances").join(version);
    fs::create_dir_all(&p).map_err(e)?;
    Command::new("explorer").arg(p).spawn().map_err(e)?;
    Ok(())
}

const CONTENT: &str = "https://raw.githubusercontent.com/r1tr1ggg-maker/ember-launcher/main/content/";
/// Манифест и список файлов, которые надо установить. Разрешены только безопасные папки.
async fn pending(app: &AppHandle, dir: &str) -> R<(Value, Vec<(Value, PathBuf)>)> {
    let m = get_json(&http(), &format!("{CONTENT}manifest.json")).await?;
    let mut list = vec![];
    for f in arr(&m["files"]) {
        let (mc, path) = (s(&f["minecraft"]), s(&f["path"]));
        let safe = |p: &str| !p.contains(['\\', ':']) && p.split('/').all(|x| !x.is_empty() && x != "." && x != "..");
        let top = path.split('/').next().unwrap_or_default();
        if !safe(&mc) || mc.contains('/') || !safe(&path) || !["mods", "config", "resourcepacks", "fixes"].contains(&top)
            || !s(&f["url"]).starts_with(CONTENT) { return Err(format!("bad_manifest|{path}")); }
        let dest = root_of(app, dir)?.join("instances").join(mc).join(path);
        let need = match fs::read(&dest) {
            Ok(d) => f["overwrite"] == true && !matches(&d, &s(&f["sha256"])),
            Err(_) => true,
        };
        if need { list.push((f, dest)); }
    }
    Ok((m, list))
}
#[tauri::command]
async fn check_fixes(app: AppHandle, dir: String) -> R<Value> {
    let (m, list) = pending(&app, &dir).await?;
    Ok(json!({"count": list.len(), "version": m["version"], "mandatory": m["mandatory"], "changelog": m["changelog"]}))
}
#[tauri::command]
async fn apply_fixes(app: AppHandle, dir: String) -> R<()> {
    let (m, list) = pending(&app, &dir).await?;
    let root = root_of(&app, &dir)?;
    let (c, mut ready) = (http(), vec![]);
    // сначала всё скачать и проверить, потом заменять
    for (i, (f, dest)) in list.into_iter().enumerate() {
        status(&app, &format!("fix_get|{}", i + 1), 50);
        let tmp = root.join(".tmp").join(format!("{i}"));
        fetch(c.clone(), s(&f["url"]), tmp.clone(), s(&f["sha256"])).await?;
        ready.push((tmp, dest));
    }
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_err(e)?.as_secs();
    for (tmp, dest) in ready {
        if dest.exists() {
            let old = root.join(format!("backups/{stamp}")).join(dest.strip_prefix(&root).map_err(e)?);
            fs::create_dir_all(old.parent().ok_or("bad path")?).map_err(e)?;
            fs::copy(&dest, old).map_err(e)?;
        }
        fs::create_dir_all(dest.parent().ok_or("bad path")?).map_err(e)?;
        let mut done = fs::OpenOptions::new().create(true).append(true).open(root.join("fixed.txt")).map_err(e)?;
        writeln!(done, "{}", dest.display()).map_err(e)?;
        fs::rename(tmp, dest).map_err(|x| format!("close_game|{x}"))?;
    }
    status(&app, &format!("updated|{}", s(&m["version"])), 100);
    Ok(())
}

#[tauri::command]
fn open_skins() -> R<()> {
    Command::new("explorer").arg("https://grubielauncher.com/uk/skins").spawn().map_err(e)?;
    Ok(())
}

fn main() {
    tauri::Builder::default()
        .plugin(tauri_plugin_updater::Builder::new().build())
        .invoke_handler(tauri::generate_handler![versions, auto_ram, play, upload, logs, open_dir, check_fixes, apply_fixes, open_skins])
        .run(tauri::generate_context!())
        .expect("tauri");
}
