//! 多服务器注册表（Desk#102 §2.1）：`servers.json` + 每台一份 token 文件。
//!
//! **真相在这台机器上**：服务器地址、显示名、排序、当前选择、停用状态都属于 Desk，
//! 引擎那边**没有** `/v1/servers`，也不该有 —— 一台 Nous 不需要知道别的 Nous 存在。
//!
//! ## 两条不许破的线
//!
//! 1. **token 不进 `servers.json`**。每台一份 `credentials/<serverId>`，0600，
//!    tmp + rename 原子写。`servers.json` 可以随便给人看，token 文件不行。
//! 2. **坏配置不静默清空**。`servers.json` 解析失败 → 原样返回错误，文件一个字不动；
//!    界面把错误摆出来（「去修 / 去删」是用户的选择），绝不「读不懂就当没有服务器」。
//!
//! ## `desktop.toml` 是**迁移来源**，不是第二个真相
//!
//! 首次启动（`servers.json` 不存在或没有条目）时把 `desktop.toml` 的 host/token
//! 收成第一条记录，之后运行期只看注册表。`desktop.toml` 仍然会被写（设置页保存），
//! 但它只描述「注册表里当前那台」—— 两条互相漂移的「当前地址」是最坏的情况。
//!
//! ## id 是本地生成的，不复用
//!
//! 删除一台之后它的 id 再也不发给新建的那台：会话归属、发件箱幂等键、草稿都按
//! `serverId` 分域（Desk#102 §2.2），复用 id 等于把两台的本地状态续在一起。
//! 迁移来的第一条用 **host 派生的确定性 id**（`srv-<hash>`），这样同一份
//! `desktop.toml` 反复迁移也不会造出第二条。

use std::path::{Path, PathBuf};

use crate::config::{APP_DIR, Config};

/// 盘上格式的版本。改字段形状时认它做迁移。
const VERSION: u64 = 1;

/// 注册表文件名（在 `~/.config/nousdesk/` 下）。
const FILE: &str = "servers.json";
/// 每台 token 的目录（同上）。
const CRED_DIR: &str = "credentials";
/// 显示名最长多少个字（卡面上放得下，且不会把卡组挤变形）。
const NAME_MAX: usize = 40;

/// 一台服务器的稳定身份。**不透明**：只是本地生成的串，别从里面读出位置 / 顺序。
///
/// 形状是 `srv-<hex>`。新建时取单调纳秒（同一毫秒里连建两台也不撞），
/// 迁移时取 host 的指纹（反复迁移同一条 `desktop.toml` 得到同一个 id）。
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize)]
pub(crate) struct ServerId(String);

impl ServerId {
    /// 迁移用：host 的确定性指纹（FNV-1a 64）。**不是安全哈希**，只求同 host 同 id。
    pub(crate) fn from_host(host: &str) -> Self {
        let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
        for byte in host.trim_end_matches('/').as_bytes() {
            hash ^= u64::from(*byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
        Self(format!("srv-{hash:016x}"))
    }

    /// 新建用：单调纳秒（`local_store` 保证两次调用不同）。
    pub(crate) fn fresh() -> Self {
        Self(format!("srv-{:016x}", crate::local_store::unique_nanos()))
    }

    pub(crate) fn as_str(&self) -> &str {
        &self.0
    }

    /// 能不能进文件名：只收 `[a-z0-9-]`。
    ///
    /// 盘上的 `servers.json` 是用户能改的（`坑.md` 那类「手改配置」真发生过），
    /// id 里出现 `/` 或 `..` 就会让 token 写到别的目录去。
    fn is_safe(&self) -> bool {
        !self.0.is_empty()
            && self.0.len() <= 64
            && self
                .0
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
    }
}

impl std::fmt::Display for ServerId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// 一条记录。**没有 token 字段** —— 那是另一份文件（见模块注释）。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Record {
    pub id: ServerId,
    pub name: String,
    pub host: String,
    /// 停用的服务器不发新请求、不重连；**不删本地数据**。
    pub enabled: bool,
    pub created_at: u64,
    pub updated_at: u64,
}

impl Record {
    /// 卡面上的地址摘要：去掉 `http(s)://`，留下来源和端口。
    ///
    /// 只做展示，不改 `host` 本身 —— 真正的地址永远是 `host` 原文。
    pub(crate) fn address_summary(&self) -> String {
        authority(&self.host)
            .map(|(host, port)| match port {
                Some(port) => format!("{host}:{port}"),
                None => host,
            })
            .unwrap_or_else(|| self.host.clone())
    }

    /// 是不是本机（`127.0.0.1` / `localhost` / `[::1]`）。只用于界面上的小标。
    pub(crate) fn is_local(&self) -> bool {
        is_local_host(&self.host)
    }

    /// 主机名（不带端口、不带 scheme、不带路径）。
    pub(crate) fn hostname(&self) -> Option<String> {
        authority(&self.host).map(|(host, _)| host)
    }
}

/// 本机地址的判据（迁移时给默认名字、卡面上打小标都用它）。
fn is_local_host(host: &str) -> bool {
    matches!(authority(host).map(|(h, _)| h).as_deref(), Some("127.0.0.1" | "localhost" | "::1"))
}

/// 拆 `scheme://host[:port][/path]` → `(主机名, 端口)`。
///
/// IPv6 字面量要按 `]` 找端口：`[::1]` 不带端口时，按最后一个 `:` 切会把主机名切成 `[`。
fn authority(host: &str) -> Option<(String, Option<String>)> {
    let host = host.trim();
    // 先剥 scheme 再去尾斜杠：反过来的话 `http://` 会被削成 `http:`，让它冒充主机名。
    let rest = host
        .strip_prefix("https://")
        .or_else(|| host.strip_prefix("http://"))
        .unwrap_or(host)
        .trim_end_matches('/');
    let authority = rest.split('/').next().unwrap_or(rest);
    if authority.is_empty() {
        return None;
    }
    if let Some(tail) = authority.strip_prefix('[') {
        // `[::1]` 或 `[::1]:4789`
        if let Some((name, after)) = tail.split_once(']') {
            let port = after.strip_prefix(':').filter(|p| !p.is_empty());
            return Some((name.to_string(), port.map(str::to_string)));
        }
        return Some((authority.to_string(), None));
    }
    match authority.rsplit_once(':') {
        Some((name, port)) if !name.is_empty() && !port.is_empty() => {
            Some((name.to_string(), Some(port.to_string())))
        }
        _ => Some((authority.to_string(), None)),
    }
}

/// 盘上的整份注册表。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Registry {
    pub version: u64,
    /// 当前查看的那一台。`None` = 一台都没有（或还没选过）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active: Option<ServerId>,
    #[serde(default)]
    pub servers: Vec<Record>,
}

impl Default for Registry {
    fn default() -> Self {
        Self { version: VERSION, active: None, servers: Vec::new() }
    }
}

/// 一次迁移做了什么（界面要能说清楚「这台是从哪儿来的」）。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct Migration {
    /// 新建了哪一条（`None` = 已经有记录，什么都没做）。
    pub created: Option<ServerId>,
    /// token 是不是从 `desktop.toml` / token 文件收过来的。
    pub token_taken: bool,
}

// ── 路径 ────────────────────────────────────────────────────

/// 注册表路径。`NOUS_DESK_SERVERS` 可覆盖（验收脚本 / 测试用，跟 `NOUS_DESKTOP_CONFIG` 同一个规矩）。
pub(crate) fn path() -> Option<PathBuf> {
    if let Ok(explicit) = std::env::var("NOUS_DESK_SERVERS") {
        return Some(PathBuf::from(explicit));
    }
    dirs::config_dir().map(|dir| dir.join(APP_DIR).join(FILE))
}

/// 某台的 token 文件。`None` = id 不安全或找不到配置目录（**不猜路径**）。
pub(crate) fn token_path(id: &ServerId) -> Option<PathBuf> {
    if !id.is_safe() {
        log::warn!("serverId 里有意料外的字符，拒绝拼 token 路径：{id}");
        return None;
    }
    dirs::config_dir().map(|dir| {
        dir.join(APP_DIR).join(CRED_DIR).join(id.as_str())
    })
}

// ── 读 / 写 ──────────────────────────────────────────────────

/// 读注册表。文件不存在 → 空表（不是错误）；存在但读不懂 → `Err`（**不清空**）。
pub(crate) fn load() -> Result<Registry, String> {
    match path() {
        Some(p) => load_from(&p),
        None => Ok(Registry::default()),
    }
}

pub(crate) fn load_from(path: &Path) -> Result<Registry, String> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Registry::default()),
        Err(e) => return Err(format!("读不了 {}：{e}", path.display())),
    };
    if text.trim().is_empty() {
        return Ok(Registry::default());
    }
    let mut reg: Registry = serde_json::from_str(&text)
        .map_err(|e| format!("{} 不是合法 JSON：{e}", path.display()))?;
    // 版本比我们新：**不猜**。旧客户端擅自降级写回会把新字段抹掉。
    if reg.version > VERSION {
        return Err(format!(
            "{} 的 version 是 {}，比这个版本认得的 {VERSION} 新；升级 NousDesk 再打开（不降级写回）",
            path.display(),
            reg.version
        ));
    }
    reg.version = VERSION;
    // Desk#102 评审：这两个 id 不是 `ServerId::fresh` 造的（月秒时间戳 / 手写的字形），
    // 是演示卡组时手工塞进 `servers.json` 的占位。它们会让人把「假服务器」当成真连接，
    // 也可能和真记录同 host。**只删这两个已知占位**，不动任何用户真记录；删完原子写回。
    const DEMO_IDS: [&str; 2] = ["srv-0000aaaa1111bbbb", "srv-0000cccc2222dddd"];
    let before = reg.servers.len();
    reg.servers
        .retain(|record| !DEMO_IDS.contains(&record.id.as_str()));
    if reg.servers.len() != before {
        if reg
            .active
            .as_ref()
            .is_some_and(|id| DEMO_IDS.contains(&id.as_str()))
        {
            reg.active = reg.servers.first().map(|record| record.id.clone());
        }
        log::info!(
            "注册表清理：移除 {} 条演示服务器（Desk#102 评审）",
            before - reg.servers.len()
        );
        save_to(&reg, path)?;
    }
    // 手改出来的重复 id：只留第一条，其余在界面里按「坏记录」摆着（不静默删文件）。
    let mut seen = std::collections::HashSet::new();
    reg.servers.retain(|r| seen.insert(r.id.clone()));
    Ok(reg)
}

pub(crate) fn save(reg: &Registry) -> Result<(), String> {
    match path() {
        Some(p) => save_to(reg, &p),
        None => Err("找不到用户配置目录".to_string()),
    }
}

pub(crate) fn save_to(reg: &Registry, path: &Path) -> Result<(), String> {
    let text = serde_json::to_string_pretty(reg).map_err(|e| format!("写不出来：{e}"))?;
    crate::local_store::write_atomic(path, &(text + "\n"))
}

/// 写 token：0600 + tmp + rename。空串 = 删掉这份文件。
pub(crate) fn write_token(id: &ServerId, token: &str) -> Result<(), String> {
    let path = token_path(id).ok_or_else(|| format!("{id} 的 token 路径拼不出来"))?;
    if token.trim().is_empty() {
        return match std::fs::remove_file(&path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(format!("删不了 {}：{e}", path.display())),
        };
    }
    write_secret(&path, token)
}

/// 读 token。读不到（没写过 / 权限不对）就 `None` —— 跟 `desktop.toml` 没 token 一样。
pub(crate) fn read_token(id: &ServerId) -> Option<String> {
    let path = token_path(id)?;
    match std::fs::read_to_string(&path) {
        Ok(text) => {
            let token = text.trim();
            if token.is_empty() { None } else { Some(token.to_string()) }
        }
        Err(_) => None,
    }
}

/// 0600 的原子写：先按 0600 建 tmp，再 rename。
///
/// 顺序不能反 —— 先按默认权限写完再 `chmod`，中间那一小段 token 是 0644 的。
fn write_secret(path: &Path, text: &str) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("建不了目录 {}：{e}", dir.display()))?;
        set_mode(dir, 0o700);
    }
    let tmp = path.with_extension("tmp");
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        opts.mode(0o600);
    }
    let mut file = opts
        .open(&tmp)
        .map_err(|e| format!("写不了 {}：{e}", tmp.display()))?;
    use std::io::Write as _;
    file.write_all(text.as_bytes())
        .map_err(|e| format!("写不了 {}：{e}", tmp.display()))?;
    file.flush().map_err(|e| format!("写不了 {}：{e}", tmp.display()))?;
    drop(file);
    set_mode(&tmp, 0o600);
    std::fs::rename(&tmp, path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("换不了 {} → {}：{e}", tmp.display(), path.display())
    })
}

#[cfg(unix)]
fn set_mode(path: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt as _;
    let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode));
}

#[cfg(not(unix))]
fn set_mode(_path: &Path, _mode: u32) {}

// ── 校验（纯函数，界面和保存都过这一处） ────────────────────

/// 校验显示名。返回清洗后的值（去首尾空白）。
pub(crate) fn check_name(raw: &str) -> Result<String, String> {
    let name = raw.trim();
    if name.is_empty() {
        return Err("显示名不能空着".to_string());
    }
    if name.chars().count() > NAME_MAX {
        return Err(format!("显示名最多 {NAME_MAX} 个字"));
    }
    Ok(name.to_string())
}

/// 校验地址。返回清洗后的值（去尾斜杠）。
///
/// 只收 `http://` / `https://`：没有 scheme 的串既可能是 host 也可能是路径，
/// 猜错了症状是「所有请求 404」，比直接说「补上 http://」难查得多。
pub(crate) fn check_host(raw: &str) -> Result<String, String> {
    let host = raw.trim();
    if host.is_empty() {
        return Err("地址不能空着".to_string());
    }
    let (scheme, _) = host
        .split_once("://")
        .ok_or_else(|| "地址要带 http:// 或 https://".to_string())?;
    if !matches!(scheme, "http" | "https") {
        return Err(format!("只认 http / https，不认 {scheme}://"));
    }
    let (name, port) = authority(host).ok_or_else(|| "地址里没有主机名".to_string())?;
    if name.is_empty() {
        return Err("地址里没有主机名".to_string());
    }
    if let Some(port) = port
        && port.parse::<u16>().is_err()
    {
        return Err(format!("端口不是 1–65535 的数：{port}"));
    }
    Ok(host.trim_end_matches('/').to_string())
}

/// token 的展示形：**只留尾巴 4 位**。日志 / 界面 / 导出都只许出现这个。
pub(crate) fn mask(token: &str) -> String {
    let chars: Vec<char> = token.trim().chars().collect();
    if chars.len() < 4 {
        return "••••".to_string();
    }
    let tail: String = chars[chars.len() - 4..].iter().collect();
    format!("••••{tail}")
}

// ── 增删改（纯函数：拿一份注册表进去，还一份新的出来） ──────

impl Registry {
    pub(crate) fn active_record(&self) -> Option<&Record> {
        let id = self.active.as_ref()?;
        self.servers.iter().find(|r| &r.id == id)
    }

    pub(crate) fn get(&self, id: &ServerId) -> Option<&Record> {
        self.servers.iter().find(|r| &r.id == id)
    }

    /// 同 host 的既有记录（「重复提示」，不拦 —— 同 host 不同 token 也可能是两套环境）。
    pub(crate) fn by_host(&self, host: &str) -> Option<&Record> {
        let host = host.trim_end_matches('/');
        self.servers.iter().find(|r| r.host.trim_end_matches('/') == host)
    }

    /// 加一条。`id` 由这里生成（调用方不该自己造 id）。
    ///
    /// 「唯一一个默认项 / 排序」都靠 `servers` 的顺序 + `active` 表达，
    /// 没有第二个 `isDefault` 字段会跟顺序打架。
    pub(crate) fn insert(&mut self, name: &str, host: &str, now: u64) -> Result<ServerId, String> {
        let name = check_name(name)?;
        let host = check_host(host)?;
        let id = ServerId::fresh();
        self.servers.push(Record {
            id: id.clone(),
            name,
            host,
            enabled: true,
            created_at: now,
            updated_at: now,
        });
        if self.active.is_none() {
            self.active = Some(id.clone());
        }
        Ok(id)
    }

    /// 改一条（只改调用方给了的字段）。`host` 变了的记录**不搬本地数据**：
    /// 同一个 id 换了地址等于换了一台机器，会话归属得重新看（Desk#102 §2.2）。
    pub(crate) fn update(
        &mut self,
        id: &ServerId,
        name: Option<&str>,
        host: Option<&str>,
        now: u64,
    ) -> Result<(), String> {
        let name = name.map(check_name).transpose()?;
        let host = host.map(check_host).transpose()?;
        let rec = self
            .servers
            .iter_mut()
            .find(|r| &r.id == id)
            .ok_or_else(|| format!("没有这台服务器：{id}"))?;
        if let Some(name) = name {
            rec.name = name;
        }
        if let Some(host) = host {
            rec.host = host;
        }
        rec.updated_at = now;
        Ok(())
    }

    /// 删一条（连同它的位置）。删掉的如果是当前那台，`active` 落到剩下第一条。
    pub(crate) fn remove(&mut self, id: &ServerId) -> Option<Record> {
        let ix = self.servers.iter().position(|r| &r.id == id)?;
        let rec = self.servers.remove(ix);
        if self.active.as_ref() == Some(id) {
            self.active = self.servers.first().map(|r| r.id.clone());
        }
        Some(rec)
    }

    pub(crate) fn set_enabled(&mut self, id: &ServerId, enabled: bool, now: u64) -> Result<(), String> {
        let rec = self
            .servers
            .iter_mut()
            .find(|r| &r.id == id)
            .ok_or_else(|| format!("没有这台服务器：{id}"))?;
        rec.enabled = enabled;
        rec.updated_at = now;
        Ok(())
    }

    /// 切当前那台。**只认注册表里有的 id** —— 手改过的 active 不该让界面悬空。
    pub(crate) fn set_active(&mut self, id: &ServerId) -> Result<(), String> {
        if !self.servers.iter().any(|r| &r.id == id) {
            return Err(format!("没有这台服务器：{id}"));
        }
        self.active = Some(id.clone());
        Ok(())
    }

    /// 当前位置（卡组的 cur）。没有当前项时指向第一条；一台都没有 = `None`。
    pub(crate) fn active_index(&self) -> Option<usize> {
        let active = self.active.as_ref()?;
        self.servers
            .iter()
            .position(|r| &r.id == active)
            .or(if self.servers.is_empty() { None } else { Some(0) })
    }

    /// 首次启动：把 `desktop.toml` 那一条收进来。**只在一条记录都没有时动手**。
    ///
    /// 反复启动不会重复建（id 由 host 派生、且已经存在就什么都不做），
    /// 所以迁移可以放心每次启动都调一次。
    pub(crate) fn migrate_from_config(&mut self, cfg: &Config, now: u64) -> Migration {
        if !self.servers.is_empty() {
            return Migration::default();
        }
        let Ok(host) = check_host(&cfg.host) else {
            // 老配置里的地址不合法：不造记录，界面会照「一台都没有」显示并让人手填。
            return Migration::default();
        };
        let name = if is_local_host(&host) {
            "本机".to_string()
        } else {
            host.trim_start_matches("http://")
                .trim_start_matches("https://")
                .trim_end_matches('/')
                .to_string()
        };
        let id = ServerId::from_host(&host);
        self.servers.push(Record {
            id: id.clone(),
            name,
            host,
            enabled: true,
            created_at: now,
            updated_at: now,
        });
        if self.active.is_none() {
            self.active = Some(id.clone());
        }
        // `desktop.toml` 里的 token 收成这台的文件（已经有一份不覆盖 —— 用户可能刚写过）。
        let mut token_taken = false;
        if read_token(&id).is_none()
            && let Some(token) = cfg.token.as_deref().map(str::trim).filter(|t| !t.is_empty())
            && write_token(&id, token).is_ok()
        {
            token_taken = true;
        }
        Migration { created: Some(id), token_taken }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmpdir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "nousdesk-servers-{}-{name}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn rec(host: &str) -> Config {
        Config { host: host.to_string(), token: None }
    }

    /// 迁移一次：建一条、选成当前、名字是人话。
    #[test]
    fn 首次启动收下_desktop_toml_那一条() {
        let mut reg = Registry::default();
        let m = reg.migrate_from_config(&rec("http://192.168.1.7:4789"), 100);
        assert!(m.created.is_some(), "该建一条");
        assert_eq!(reg.servers.len(), 1);
        assert_eq!(reg.servers[0].name, "192.168.1.7:4789");
        assert!(reg.servers[0].enabled);
        assert_eq!(reg.active.as_ref(), Some(&reg.servers[0].id));
    }

    /// 反复启动不重复建：第二次什么都不做。
    #[test]
    fn 迁移是幂等的() {
        let mut reg = Registry::default();
        reg.migrate_from_config(&rec("http://127.0.0.1:4789"), 100);
        let again = reg.migrate_from_config(&rec("http://127.0.0.1:4789"), 200);
        assert_eq!(again.created, None);
        assert_eq!(reg.servers.len(), 1);
    }

    /// 本机地址在卡面上叫「本机」，不是 `127.0.0.1:4789`。
    #[test]
    fn 本机地址有名字() {
        let mut reg = Registry::default();
        reg.migrate_from_config(&rec("http://127.0.0.1:4789"), 1);
        assert_eq!(reg.servers[0].name, "本机");
        assert!(reg.servers[0].is_local());
        assert_eq!(reg.servers[0].address_summary(), "127.0.0.1:4789");
        let remote = Record {
            host: "http://10.0.0.2:4789".into(),
            ..reg.servers[0].clone()
        };
        assert!(!remote.is_local());
        assert_eq!(remote.hostname().as_deref(), Some("10.0.0.2"));
        // IPv6 字面量（带 / 不带端口都要拆对）。
        let v6 = Record { host: "http://[::1]:4789".into(), ..reg.servers[0].clone() };
        assert!(v6.is_local());
        assert_eq!(v6.address_summary(), "::1:4789");
        let v6_bare = Record { host: "http://[::1]".into(), ..reg.servers[0].clone() };
        assert!(v6_bare.is_local(), "不带端口的 IPv6 也要认得出来");
    }

    /// token 文件：0600、原子写、覆盖不留 tmp。
    #[test]
    fn token_文件是_0600_且不留_tmp() {
        let dir = tmpdir("secret");
        let path = dir.join("cred").join("srv-1");
        write_secret(&path, "t1").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "t1");
        assert!(!path.with_extension("tmp").exists(), "tmp 没被 rename 走");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "token 文件必须 0600，实际 {mode:o}");
        }
        write_secret(&path, "t2").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "t2");
    }

    /// id 由 host 派生：同一份配置换个时刻迁移也得到同一个 id（不复用、也不漂）。
    #[test]
    fn 迁移来的_id_只跟_host_有关() {
        assert_eq!(
            ServerId::from_host("http://a.test:1"),
            ServerId::from_host("http://a.test:1/")
        );
        assert_ne!(
            ServerId::from_host("http://a.test:1"),
            ServerId::from_host("http://a.test:2")
        );
    }

    /// 新建的 id 不撞、都安全（能进文件名）。
    #[test]
    fn 新_id_不撞且能进文件名() {
        let ids: std::collections::HashSet<String> =
            (0..500).map(|_| ServerId::fresh()).map(|i| i.0).collect();
        assert_eq!(ids.len(), 500);
        for id in ids {
            assert!(ServerId(id.clone()).is_safe(), "{id:?}");
        }
    }

    /// 手改出来的 `../` id 不许拼 token 路径。
    #[test]
    fn 不安全的_id_拼不出_token_路径() {
        assert!(token_path(&ServerId("../../etc/passwd".into())).is_none());
        assert!(token_path(&ServerId("srv-ok-1".into())).is_some());
    }

    /// 地址校验：只认 http/https，端口要能解。
    #[test]
    fn 地址校验说人话() {
        assert_eq!(check_host(" http://a.test:4789/ ").unwrap(), "http://a.test:4789");
        assert!(check_host("").is_err());
        assert!(check_host("a.test:4789").unwrap_err().contains("http://"));
        assert!(check_host("ftp://a.test").is_err());
        assert!(check_host("http://").is_err());
        assert!(check_host("http://a.test:99999").is_err());
        assert!(check_host("http://[::1]").is_ok(), "不带端口的 IPv6 是合法地址");
        // 带路径前缀的反向代理是合法地址（引擎地址可能有前缀）。
        assert_eq!(check_host("https://x.test/nous").unwrap(), "https://x.test/nous");
    }

    /// 显示名校验：空 / 超长都说清楚。
    #[test]
    fn 显示名校验() {
        assert_eq!(check_name("  家里  ").unwrap(), "家里");
        assert!(check_name("   ").is_err());
        assert!(check_name(&"名".repeat(41)).unwrap_err().contains("40"));
    }

    /// 掩码只留尾巴 4 位；太短就全遮（别把短 token 露出来）。
    #[test]
    fn token_掩码只露尾巴() {
        assert_eq!(mask("abcdefgh1234"), "••••1234");
        assert_eq!(mask("ab"), "••••");
    }

    /// 增删改：加的两条顺序就是卡组顺序；删当前那台，`active` 落到剩下第一条。
    #[test]
    fn 增删改与当前项() {
        let mut reg = Registry::default();
        let a = reg.insert("A", "http://a.test:1", 10).unwrap();
        let b = reg.insert("B", "http://b.test:2", 11).unwrap();
        assert_eq!(reg.active.as_ref(), Some(&a), "第一条自动成为当前");
        reg.set_active(&b).unwrap();
        assert_eq!(reg.active_index(), Some(1));
        reg.remove(&b);
        assert_eq!(reg.active.as_ref(), Some(&a), "删当前那台要退到剩下第一条");
        assert!(reg.remove(&b).is_none(), "删不存在的没有副作用");
    }

    /// 自动生成的 id 不该被 `update` 换掉（换 id = 把本地状态续到另一台）。
    #[test]
    fn 改名不换_id() {
        let mut reg = Registry::default();
        let id = reg.insert("旧名", "http://a.test:1", 1).unwrap();
        reg.update(&id, Some("新名"), None, 2).unwrap();
        assert_eq!(reg.servers[0].id, id);
        assert_eq!(reg.servers[0].name, "新名");
        assert_eq!(reg.servers[0].updated_at, 2);
    }

    /// 坏 JSON **不清空**：报错、文件原样留着。
    #[test]
    fn 坏配置报错且不动文件() {
        let dir = tmpdir("corrupt");
        let path = dir.join("servers.json");
        std::fs::write(&path, "{ 这不是 json").unwrap();
        let err = load_from(&path).unwrap_err();
        assert!(err.contains("不是合法 JSON"), "{err}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{ 这不是 json");
    }

    /// 版本比客户端新：拒绝读，不降级写回。
    #[test]
    fn 版本比客户端新就拒绝() {
        let dir = tmpdir("future");
        let path = dir.join("servers.json");
        std::fs::write(&path, r#"{"version":99,"servers":[]}"#).unwrap();
        assert!(load_from(&path).unwrap_err().contains("99"));
    }

    /// 落盘再读回来是同一份（无 token 字段 —— 这份文件可以随便给人看）。
    #[test]
    fn 存读一圈还是一样的() {
        let dir = tmpdir("roundtrip");
        let path = dir.join("servers.json");
        let mut reg = Registry::default();
        let id = reg.insert("家里", "http://127.0.0.1:4789", 7).unwrap();
        reg.set_enabled(&id, false, 8).unwrap();
        save_to(&reg, &path).unwrap();
        let back = load_from(&path).unwrap();
        assert_eq!(back, reg);
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(!text.contains("token"), "servers.json 里不许有 token：{text}");
    }

    /// 文件不存在 = 空表，不是错误（装好就能开）。
    #[test]
    fn 没有文件就是空表() {
        let dir = tmpdir("missing");
        let reg = load_from(&dir.join("nope.json")).unwrap();
        assert!(reg.servers.is_empty());
        assert_eq!(reg.version, VERSION);
    }
    /// Desk#102 评审：演示卡组的两个手写 id 在加载时清掉，真记录与 active 不被误伤。
    #[test]
    fn 演示服务器在加载时被清掉_真记录保留() {
        let dir = tmpdir("demo-clean");
        let path = dir.join("servers.json");
        std::fs::write(
            &path,
            r#"{"version":1,"active":"srv-0000aaaa1111bbbb","servers":[
                {"id":"srv-0000aaaa1111bbbb","name":"j1900","host":"http://a.test:1","enabled":true,"createdAt":1,"updatedAt":1},
                {"id":"srv-real0000000001","name":"真机器","host":"http://b.test:2","enabled":true,"createdAt":2,"updatedAt":2},
                {"id":"srv-0000cccc2222dddd","name":"备份 NAS","host":"http://nas.local:3","enabled":false,"createdAt":3,"updatedAt":3}
            ]}"#,
        )
        .unwrap();
        let reg = load_from(&path).unwrap();
        assert_eq!(reg.servers.len(), 1, "两条演示记录都清掉，真记录留着");
        assert_eq!(reg.servers[0].name, "真机器");
        assert_eq!(
            reg.active.as_ref().map(ServerId::as_str),
            Some("srv-real0000000001"),
            "active 指向被删的演示项时要落到第一条真记录"
        );
        let back = load_from(&path).unwrap();
        assert_eq!(back, reg, "清理要原子写回，第二次读不再变");
    }
}
