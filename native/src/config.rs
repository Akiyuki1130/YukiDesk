//! 从 2.x 导入一份配置，之后独立写入。保留未知键，避免通过旧版设置窗口保存时丢失数据。
use serde_json::{Value, json};
use std::{
    env, fs,
    io::{self, Write},
    path::{Path, PathBuf},
};
pub trait Pref {
    fn yes(&self, key: &str) -> bool;
    fn num(&self, key: &str) -> i32;
    fn dec(&self, key: &str) -> f32;
    fn str(&self, key: &str) -> &str;
    fn items(&self, key: &str) -> &[Value];
    fn rgb(&self, key: &str) -> u32;
}
impl Pref for Value {
    fn yes(&self, k: &str) -> bool {
        self[k].as_bool().unwrap_or(false)
    }
    fn num(&self, k: &str) -> i32 {
        self[k].as_f64().unwrap_or_default() as i32
    }
    fn dec(&self, k: &str) -> f32 {
        self[k].as_f64().unwrap_or_default() as f32
    }
    fn str(&self, k: &str) -> &str {
        self[k].as_str().unwrap_or_default()
    }
    fn items(&self, k: &str) -> &[Value] {
        self[k].as_array().map_or(&[], Vec::as_slice)
    }
    fn rgb(&self, k: &str) -> u32 {
        u32::from_str_radix(self.str(k).trim_start_matches('#'), 16).unwrap_or_default() & 0xffffff
    }
}
pub fn defaults(root: &Path) -> Value {
    let mut s = json!({
    "SchemaVersion":3,"StorageRoot":root,"Folders":[],"LinkedFolders":[],"FolderViews":{},"FolderShortcuts":[null,null,null],
    "BarLayout":[],"DesktopLinks":[],"RecentDesktopTargets":[],"DesktopPresets":[],"AppScenes":[],"EdgeExcludedApps":[],
    "ThemeColor":"#1D1E28","ThemeTextColor":"#FFFFFF","ThemeOpacity":0.76,"FollowCapsuleBackground":true,
    "BorderEnabled":true,"BorderColor":"#FFFFFF","BorderOpacity":0.30,"BorderThickness":1,"Scale":1.0,
    "BarBgColor":"#000000","BarBgOpacity":0,"GlassTint":"#161823","GlassTintOpacity":0.18,"GlassOpacity":1.0,
    "GlassBlurRadius":24,"GlassRim":0.5,"GlassRefraction":0.45,"GlassFrost":0.22,"GlassChroma":0.35,
    "PillMaterial":0,"GlassStyle":0,"GlassMaxFps":0,"WallpaperFadeDurationMs":360,"AnimationDurationMs":180,
    "HoverCloseDelayMs":250,"RevealEdgeDwellMs":110,"RevealDurationSeconds":5,"RevealHotkeyKey":68,
    "RevealHotkeyModifiers":3,"DesktopSpaceHeight":46,"FocusMinutes":25,"BreakMinutes":5,
    "ShowSeconds":true,"AutoCheckUpdate":true,"RecycleNewestFirst":true,"CopyOnFolderDrop":false,
    "SettingsThemeMode":0,"EcoWhenCovered":true,"ShowClock":true,"FolderCompact":false
    });
    for (_, _, key, _) in MODULES {
        if !key.is_empty() && key != "ShowFavorites" {
            s[key] = true.into()
        }
    }
    s
}
pub const MODULES: [(&str, &str, &str, i32); 16] = [
    ("settings", "设置", "", 0),
    ("power", "电源", "ShowPower", 0),
    ("thispc", "此电脑", "ShowThisPc", 0),
    ("recycle", "回收站", "ShowRecycleBin", 0),
    ("folders", "小文件夹", "ShowFolders", 0),
    ("favorites", "常用项", "ShowFavorites", 0),
    ("clock", "时钟", "ShowClock", 1),
    ("cpu", "处理器", "ShowMonitorCpu", 2),
    ("gpu", "显卡", "ShowMonitorGpu", 2),
    ("memory", "内存", "ShowMonitorMemory", 2),
    ("network", "网络", "ShowMonitorNetwork", 2),
    ("performance", "综合性能", "", 2),
    ("spectrum", "频谱", "ShowSpectrum", 2),
    ("music", "音乐", "ShowMusic", 2),
    ("volume", "音量", "ShowVolume", 2),
    ("battery", "电池", "ShowBattery", 2),
];
pub fn normalize(s: &mut Value, root: &Path) {
    let mut base = defaults(root);
    if let Some(m) = s.as_object() {
        for (k, v) in m {
            if !v.is_null() {
                base[k] = v.clone()
            }
        }
    }
    if !Path::new(base.str("StorageRoot")).is_absolute() {
        base["StorageRoot"] = json!(root)
    }
    if base.num("GlassStyle") < 0 {
        base["GlassStyle"] = 0.into()
    }
    for (k, min, max) in [
        ("Scale", 0.75, 1.5),
        ("AnimationDurationMs", 0., 1200.),
        ("HoverCloseDelayMs", 80., 2000.),
        ("FocusMinutes", 1., 120.),
        ("BreakMinutes", 1., 60.),
        ("RevealDurationSeconds", 1., 30.),
        ("RevealEdgeDwellMs", 0., 1500.),
        ("DesktopSpaceHeight", 32., 200.),
        ("GlassMaxFps", 0., 300.),
    ] {
        let v = base.dec(k);
        if v < min || v > max {
            base[k] = v.clamp(min, max).into()
        }
    }
    let mut order = vec![];
    for row in base.items("BarLayout") {
        let id = row.str("Id");
        if MODULES.iter().any(|a| a.0 == id) && !order.iter().any(|v: &Value| v.str("Id") == id) {
            order.push(json!({"Id":id,"Zone":row.num("Zone").clamp(0,2),"KeepVisible":row.yes("KeepVisible")}));
        }
    }
    for (id, _, _, zone) in MODULES {
        if !order.iter().any(|v| v.str("Id") == id) {
            order.push(json!({"Id":id,"Zone":if id=="clock"&&base.yes("TimeOnRight"){2}else{zone},"KeepVisible":matches!(id,"settings"|"clock")}))
        }
    }
    base["BarLayout"] = Value::Array(order);
    for k in [
        "LinkedFolders",
        "Folders",
        "DesktopLinks",
        "RecentDesktopTargets",
        "DesktopPresets",
        "AppScenes",
        "EdgeExcludedApps",
    ] {
        if !base[k].is_array() {
            base[k] = json!([])
        }
    }
    if !base["FolderViews"].is_object() {
        base["FolderViews"] = json!({})
    }
    base["FolderShortcuts"] = json!([
        base["FolderShortcuts"][0],
        base["FolderShortcuts"][1],
        base["FolderShortcuts"][2]
    ]);
    base["SchemaVersion"] = 3.into();
    *s = base
}
pub struct Store {
    pub dir: PathBuf,
    pub root: PathBuf,
    pub s: Value,
    pub isolated: bool,
}
impl Store {
    pub fn load() -> io::Result<Self> {
        let test = env::var_os("YUKIDESK_PROFILE").map(PathBuf::from);
        let dir = test
            .clone()
            .unwrap_or_else(|| PathBuf::from(env::var_os("APPDATA").unwrap()).join("YukiDesk"));
        let root = test
            .clone()
            .unwrap_or_else(|| PathBuf::from(env::var_os("LOCALAPPDATA").unwrap()).join("YukiDesk"))
            .join("MiniFolders");
        fs::create_dir_all(&dir)?;
        let mut files = vec![
            dir.join("settings-v3.json"),
            dir.join("settings-v3.backup.json"),
            dir.join("settings.json"),
            dir.join("settings.backup.json"),
        ];
        if test.is_none() {
            files.push(dir.join("../DesktopBar/settings.json"));
        }
        let mut s = recover(&files)?.unwrap_or_else(|| defaults(&root));
        if test.is_none() {
            // 预览版曾使用独立启动项，覆盖升级后以实际登录启动项为准。
            s["AutoStart"] = crate::os::autostart_enabled().into();
        }
        normalize(&mut s, &root);
        if Path::new(s.str("StorageRoot")) == root && !root.exists() {
            fs::create_dir_all(root.join("收件箱"))?;
        }
        let store = Self {
            dir,
            root,
            s,
            isolated: test.is_some(),
        };
        store.save()?;
        Ok(store)
    }
    pub fn save(&self) -> io::Result<()> {
        let p = self.dir.join("settings-v3.json");
        if let Ok(v) = read(&p) {
            if v == self.s {
                return Ok(());
            }
            write(&self.dir.join("settings-v3.backup.json"), &v)?;
        }
        write(&p, &self.s)
    }
}
fn recover(files: &[PathBuf]) -> io::Result<Option<Value>> {
    let mut invalid = None;
    for path in files {
        match read(path) {
            Ok(value) => return Ok(Some(value)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) if error.kind() == io::ErrorKind::InvalidData => {
                let copy = path.with_extension(format!("corrupt-{}", std::process::id()));
                fs::copy(path, copy)?;
                invalid.get_or_insert(error);
            }
            Err(error) => return Err(error),
        }
    }
    invalid.map_or(Ok(None), Err)
}
pub fn read(p: &Path) -> io::Result<Value> {
    if fs::metadata(p)?.len() > 16 * 1024 * 1024 {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "配置文件过大"));
    }
    let bytes = fs::read(p)?;
    let data: Value =
        serde_json::from_slice(bytes.strip_prefix(&[239, 187, 191]).unwrap_or(&bytes))
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    if !data.is_object() {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "设置格式无效"));
    }
    Ok(data)
}
pub fn write(path: &Path, v: &Value) -> io::Result<()> {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static WRITE_ID: AtomicUsize = AtomicUsize::new(0);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let id = WRITE_ID.fetch_add(1, Ordering::Relaxed);
    let tmp = path.with_extension(format!("{}-{now}-{id}.tmp", std::process::id()));
    let mut f = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp)?;
    let result = (|| {
        f.write_all(&serde_json::to_vec_pretty(v)?)?;
        f.sync_all()?;
        drop(f);
        fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    result
}
const PROFILE: &str = "BarLayout ShowPower ShowThisPc ShowRecycleBin ShowFolders ShowFavorites ShowMusic ShowVolume ShowSpectrum ShowMonitorCpu ShowMonitorGpu ShowMonitorMemory ShowMonitorNetwork CombinePerfModules PillMaterial GlassStyle FreezePanelGlass GlassMaxFps ShowInScreenCapture WallpaperOnlyCapture RevealOnTopEdge RevealWithHotkey RevealEdgeDwellMs RevealDurationSeconds RevealOnPointerScreen RevealDisplayName ReserveDesktopSpace ShowBattery ShowClock";
const ARCHIVE: &str = "BarBgColor BarBgOpacity ThemeColor ThemeOpacity ThemeTextColor BorderEnabled BorderColor BorderOpacity BorderThickness Scale AutoTheme FollowCapsuleBackground HoverCloseDelayMs AnimationDurationMs GlassOpacity GlassBlurRadius GlassTint GlassTintOpacity GlassGapFill WallpaperFadeDurationMs GlassFrost GlassRefraction GlassRim GlassChroma SettingsThemeMode TimeOnRight ShowSeconds ShowDate ShowWeekday SecondTimeZoneId FocusMinutes BreakMinutes DesktopSpaceHeight RevealHotkeyKey RevealHotkeyModifiers EdgeExcludedApps AppScenes CopyOnFolderDrop FolderCompact EcoWhenCovered";
fn subset(s: &Value, list: &str) -> Value {
    let mut v = json!({});
    for k in list.split_whitespace() {
        v[k] = s[k].clone()
    }
    v
}
pub fn profile(s: &Value) -> Value {
    subset(s, PROFILE)
}
pub fn apply(s: &mut Value, v: &Value) {
    for k in PROFILE.split_whitespace() {
        if !v[k].is_null() {
            s[k] = v[k].clone()
        }
    }
}
pub fn export(s: &Value, folders: bool) -> Value {
    json!({"Format":1,"Settings":subset(s,&format!("{PROFILE} {ARCHIVE}")),"Presets":s["DesktopPresets"],"Folders":if folders{subset(s,"LinkedFolders FolderViews InboxFolder DesktopLinks FolderShortcuts")}else{Value::Null}})
}
pub fn import(s: &mut Value, v: &Value) -> bool {
    if v.num("Format") != 1 || !v["Settings"].is_object() {
        return false;
    }
    apply(s, &v["Settings"]);
    for k in ARCHIVE.split_whitespace() {
        if !v["Settings"][k].is_null() {
            s[k] = v["Settings"][k].clone()
        }
    }
    for k in [
        "LinkedFolders",
        "FolderViews",
        "InboxFolder",
        "DesktopLinks",
        "FolderShortcuts",
    ] {
        if !v["Folders"][k].is_null() {
            s[k] = v["Folders"][k].clone()
        }
    }
    if v["Presets"].is_array() {
        s["DesktopPresets"] = v["Presets"].clone()
    }
    true
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn migration() {
        let mut v = json!({"Scale":9,"Custom":{"a":1},"BarLayout":[{"Id":"cpu","Zone":1},{"Id":"cpu"}],"TimeOnRight":true});
        normalize(&mut v, Path::new(r"C:\sample"));
        assert_eq!(v.items("BarLayout").len(), 16);
        assert_eq!(v.dec("Scale"), 1.5);
        assert_eq!(v["Custom"]["a"], 1);
        assert!(!v.yes("CopyOnFolderDrop"));
        assert_eq!(v["BarLayout"][0]["Id"], "cpu")
    }
    #[test]
    fn layout_backup() {
        let mut s = json!({"CopyOnFolderDrop":true,"FolderCompact":true,"AutoStart":true,"LinkedFolders":["A"]});
        let v = export(&s, false);
        s = json!({});
        assert!(import(&mut s, &v));
        assert!(s.yes("CopyOnFolderDrop"));
        assert!(s.yes("FolderCompact"));
        assert!(!s.yes("AutoStart"));
        assert!(s["LinkedFolders"].is_null())
    }
    #[test]
    fn recovers_from_older_settings_and_preserves_the_corrupt_files() {
        let dir = env::temp_dir().join(format!("yukidesk-recover-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let files = [
            "settings-v3.json",
            "settings-v3.backup.json",
            "settings.json",
        ]
        .map(|name| dir.join(name));
        assert!(recover(&files).unwrap().is_none());
        fs::write(&files[0], "{").unwrap();
        fs::write(&files[1], "[]").unwrap();
        assert!(recover(&files).is_err());
        let previous = json!({"ShowClock":false});
        write(&files[2], &previous).unwrap();
        assert_eq!(recover(&files).unwrap(), Some(previous));
        for (path, contents) in files.iter().zip(["{", "[]"]) {
            let copy = path.with_extension(format!("corrupt-{}", std::process::id()));
            assert_eq!(fs::read_to_string(path).unwrap(), contents);
            assert_eq!(fs::read_to_string(&copy).unwrap(), contents);
        }
        fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn saves_preserve_legacy_and_previous_version() {
        let dir = env::temp_dir().join(format!(
            "yukidesk-save-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&dir).unwrap();
        let root = dir.join("local");
        let mut s = defaults(&root);
        let legacy = dir.join("settings.json");
        write(&legacy, &s).unwrap();
        normalize(&mut s, &root);
        let mut store = Store {
            dir: dir.clone(),
            root,
            s,
            isolated: true,
        };
        store.save().unwrap();
        store.s["CopyOnFolderDrop"] = true.into();
        store.save().unwrap();
        assert!(
            read(&dir.join("settings-v3.json"))
                .unwrap()
                .yes("CopyOnFolderDrop")
        );
        assert!(
            !read(&dir.join("settings-v3.backup.json"))
                .unwrap()
                .yes("CopyOnFolderDrop")
        );
        assert!(!read(&legacy).unwrap().yes("CopyOnFolderDrop"));
        for file in [
            "settings-v3.json",
            "settings-v3.backup.json",
            "settings.json",
        ] {
            fs::remove_file(dir.join(file)).unwrap();
        }
        fs::remove_dir(dir).unwrap();
    }
}
