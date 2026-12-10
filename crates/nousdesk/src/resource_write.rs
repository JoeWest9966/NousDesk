//! 资源页的**写操作**：新建 / 编辑 / 发布 / 归档。
//!
//! 只读那一刀在 `resources.rs`（树 / 列表 / 详情）。这一刀把详情头上的按钮接上真接口：
//!
//! | 动作 | 端点 | 落在 `nous-engine` 的 |
//! |---|---|---|
//! | 新建 | `POST /v1/{kind}/create` | `skill_create` / `prompt_create` / `extension_create` |
//! | 打开编辑器 | `GET /v1/{kind}/files` + `GET /v1/{kind}/file` | `resource_file_list` / `resource_file_read` |
//! | 存草稿 | `PUT /v1/{kind}/file`（带 `base`） | `resource_save` |
//! | 发布 | `POST /v1/{kind}/publish` | `resource_publish` |
//! | 归档 / 恢复 / 真删 | `POST /v1/{kind}/{op}` | `resource_req` |
//!
//! 四条落地决定（`decisions.md` 2026-11-16）：
//! 1. 三张新建表各说各的必填项，右边**实时预览落盘内容**；
//! 2. 建完停在「未发布」并选中，**不自动发布**；提示词建完直接进编辑器；
//! 3. 发布**三个仓各走各的**，不做一键全发；
//! 4. 编辑是**整页工作台**，不是右栏抽屉。
//!
//! 一条铁律：**校验和文案都在引擎**。这里只做「必填项空没空」这种提交前的兜底，
//! 引擎回什么就显示什么（`EngineError::Engine{message}` 原样），不自己编错误话术。

use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::component::{Icon, Sizable as _, Size};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::prelude::StatefulInteractiveElement as _;
use gpui_kit::*;
use nous_engine::resource::{
    NewExtension, NewPrompt, NewSkill, Repo, RepoPendingUnit, ResourceFileEntry, SaveFile,
};

use crate::app::{Desktop, NoticeKind};
use crate::resources::{CatMenu, CatRename, CatScope, Section, Selected};

fn t() -> crate::theme::Skin {
    crate::theme::cur()
}

/// 三种条目。`Section` 是**布局**（三个段平铺），这个是**数据**（哪个仓）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Skill,
    Prompt,
    Ext,
}

impl Kind {
    pub(crate) fn repo(self) -> Repo {
        match self {
            Self::Skill => Repo::Skills,
            Self::Prompt => Repo::Prompts,
            Self::Ext => Repo::Extensions,
        }
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Skill => "技能",
            Self::Prompt => "提示词",
            Self::Ext => "扩展",
        }
    }

    /// 三段的槽位（搜索框 / 类别筛选 / 正文索引共用）。
    ///
    /// 下标只在 `resources::Section::slot` 里排一次：这里经 `repo()` →
    /// `Section::slot_of` 转一手，不自己写第二张 `Skill → 0` 的对照表（评审 E）。
    pub(crate) fn slot(self) -> usize {
        crate::resources::Section::slot_of(self.repo())
    }

    /// 编辑器打开的第一个文件：正文优先，不是先看清单。
    fn primary_file(self) -> &'static str {
        match self {
            Self::Skill => "SKILL.md",
            Self::Prompt => "PROMPT.md",
            Self::Ext => "index.js",
        }
    }
}

impl Selected {
    pub(crate) fn kind_of(&self) -> Kind {
        match self {
            Self::Skill(_) => Kind::Skill,
            Self::Prompt(_) => Kind::Prompt,
            Self::Ext(_) => Kind::Ext,
        }
    }

    pub(crate) fn name_of(&self) -> &str {
        match self {
            Self::Skill(n) | Self::Prompt(n) | Self::Ext(n) => n,
        }
    }
}

/// 四个互斥视图。浏览是只读那一刀画的三栏，其余三个占满列表 + 详情。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum View {
    #[default]
    Browse,
    New,
    Edit,
    /// 变体表单：开变体（bind）或改分支（branch）。两个都只有一个输入框，
    /// 但**落的是两个不同端点**，所以用 mode 分而不是拆两个视图。
    Variant,
    /// 改一条扩展的类别（`POST /v1/extensions/category`）。
    Category,
    /// 垃圾站：卸载过、还没真删的源码目录（`GET /v1/extensions/trash`）。
    Trash,
    /// 上游工作台（GitHub 订阅 / 导入 / 治理）。**一个视图三态**（浏览 / 挑选 / 治理）：
    /// 三态共用同一份订阅表与镜像，拆成三个视图就要把「哪些源」画三遍。
    Upstream,
}

/// 新建表单。三个仓的字段集不一样，所以「那个必填的长文本」共用 `text` 一个输入框，
/// 只是标签和落盘位置随 `kind` 变（技能 → `description`，其余 → `summary`）。
pub(crate) struct NewForm {
    pub(crate) kind: Kind,
    pub(crate) name: Entity<InputState>,
    pub(crate) text: Entity<InputState>,
    /// 只有提示词用：正文可以由调用方给，不给就落一个 `# 名字` 的标题。
    pub(crate) body: Entity<InputState>,
    pub(crate) category: Entity<InputState>,
    pub(crate) busy: bool,
    pub(crate) err: Option<String>,
}

/// 变体表单要干的两件事。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum VariantMode {
    /// 从在册扩展开一个变体：`POST /v1/repos/extend/variants/bind {id, paths}`。
    Bind,
    /// 换分支：`POST /v1/repos/extend/variants/branch {id, branch}`。
    Branch,
}

/// 改类别：一个输入框。空 = 清空类别（引擎把 `null` 当清空写进清单）。
pub(crate) struct CategoryForm {
    pub(crate) name: String,
    pub(crate) input: Entity<InputState>,
    pub(crate) busy: bool,
    pub(crate) err: Option<String>,
}

pub(crate) struct VariantForm {
    pub(crate) mode: VariantMode,
    /// Bind 时是「给哪个扩展开变体」，Branch 时是变体 id（只读展示）。
    pub(crate) name: String,
    /// Bind 时是变体 id（可改，默认 `<name>-copy`）；Branch 时不用。
    pub(crate) id: Entity<InputState>,
    /// Branch 时是新分支名（默认填现有分支）。
    pub(crate) branch: Entity<InputState>,
    pub(crate) busy: bool,
    pub(crate) err: Option<String>,
}

/// 一次编辑会话：文件清单 + 当前文件正文 + 并发闸。
pub(crate) struct EditSession {
    pub(crate) kind: Kind,
    pub(crate) name: String,
    pub(crate) files: Vec<ResourceFileEntry>,
    pub(crate) active: String,
    pub(crate) editor: Entity<TextareaState>,
    /// 写回时当 `base`；撞了就是 409，用户得先重读（别丢输入）。
    pub(crate) etag: String,
    /// 载入时的正文 —— 判「有没有改动」就比这个。
    pub(crate) saved: String,
    pub(crate) loading: bool,
    pub(crate) busy: bool,
    pub(crate) err: Option<String>,
}

impl EditSession {
    pub(crate) fn dirty(&self, current: &str) -> bool {
        is_dirty(&self.saved, current)
    }
}

/// 「有没有改动」= 正文跟载入时不一样。抽成纯函数，好在没有 GPUI 上下文的地方单测。
pub(crate) fn is_dirty(saved: &str, current: &str) -> bool {
    saved != current
}

/// 发布面板的状态。
///
/// 两半，管的事不同（demo `publish-picker` 方案 C 定稿）：
/// - **仓片抽屉**（`open` / `tab` / `picked` / `unit`）：仓级。列出这个仓待发布的每一处
///   改动，勾选后一次提交；仓名 / 分支 / 处数都在仓片上。
/// - **单条发布**（`one` / `message`）：详情右上角「发布」只发当前这一条。
///
/// 忙碌 / 成功 / 失败仍按仓各存一份（`busy` / `done` / `err`）—— 三个仓是三件独立的事，
/// 谁失败只染谁，不并成一个总状态。
#[derive(Default)]
pub(crate) struct PublishState {
    pub(crate) busy: [bool; 3],
    pub(crate) done: [bool; 3],
    pub(crate) err: [Option<String>; 3],
    /// 仓片抽屉开着没有（贴在仓片上方，不是整页）。
    pub(crate) open: bool,
    /// 抽屉里当前看哪个仓（默认跟当前段）。
    pub(crate) tab: Repo,
    /// 勾选的待发布单元，键是 `(仓, 单元名)`。用 `BTreeSet` 是为了渲染顺序稳定 ——
    /// `HashSet` 的遍历顺序每次重画都可能变，勾选行会自己跳。
    pub(crate) picked: std::collections::BTreeSet<(Repo, String)>,
    /// 详情列正在展开的那条单元（仓 + 名字），`None` = 详情照常画选中条目。
    pub(crate) unit: Option<(Repo, String)>,
    /// 单条发布开着没有 + 那个说明输入框（进视图时建，要 `window`）。
    pub(crate) one: bool,
    pub(crate) message: Option<Entity<InputState>>,
    /// 抽屉里那个说明输入框（跟单条的不是同一个：两处各写各的，互不串字）。
    pub(crate) batch_message: Option<Entity<InputState>>,
    /// 单元 → 文件改动数（`+a −d`）。按需拉 `pending/diff`，拉到就缓存。
    pub(crate) unit_diff: std::collections::HashMap<(Repo, String), UnitDiff>,
}

/// 一条待发布单元的文件级增删。一行一个文件：路径、状态字母（`M` / `A` / `D`）、增、删。
/// 空 `lines` + `loading` = 还在拉；`err` 有值 = 这一条没拉到（不画 0 行冒充「没改动」）。
#[derive(Default)]
pub(crate) struct UnitDiff {
    pub(crate) lines: Vec<(String, &'static str, usize, usize)>,
    pub(crate) loading: bool,
    pub(crate) err: Option<String>,
}

impl PublishState {
    /// 仓 → 槽位。同 `Kind::slot` / `ResourceState::slot`：**下标只在
    /// `resources::Section::slot` 里排一次**，这里转一手（评审 E）。
    pub(crate) fn idx(repo: Repo) -> usize {
        crate::resources::Section::slot_of(repo)
    }

    /// 这个单元勾上了没有。
    pub(crate) fn is_picked(&self, repo: Repo, name: &str) -> bool {
        self.picked.contains(&(repo, name.to_string()))
    }

    /// 勾 / 取消。返回勾完之后的态。
    pub(crate) fn toggle(&mut self, repo: Repo, name: &str) -> bool {
        let key = (repo, name.to_string());
        if self.picked.remove(&key) {
            false
        } else {
            self.picked.insert(key);
            true
        }
    }

    /// 这个仓勾了几条（只数还在清单里的，发布完的单元不该继续算）。
    pub(crate) fn picked_count(&self, repo: Repo, units: &[RepoPendingUnit]) -> usize {
        units.iter().filter(|u| self.is_picked(repo, &u.name)).count()
    }
}

/// 确认层要干的那件事。不可逆的动作（真删）走这里，不在列表上直接下手。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ConfirmAct {
    Archive,
    Restore,
    Purge,
    /// 编辑器里有没存的改动，关掉前问一句。
    DiscardEdit,
    /// 变体的三个动作（`/v1/repos/extend/variants/*`）。
    PublishVariant,
    Unbind,
    Prune,
    /// 删一个类别词条（会连带把挂着它的扩展的 `category` 清掉）。
    CategoryRemove,
    /// 彻底删垃圾站里的一份（按条目，不按名字）。
    TrashPurge,
    /// 把扩展目录 checkout 回某一版（Desk#67）。**停在盘上**，不 commit、不 push。
    ///
    /// 这一条不走 `resource_confirm_yes` 那条通用链：回滚要带 `hash`、要看
    /// `repo_pending` 点名的草稿路径，确认层的形状也是 460 宽 + 红框（见
    /// `ext_history::render_roll_confirm`）。这里只借 `Confirm` 那层壳做闸门 / busy / 错误原文。
    Rollback,
    /// Desk#68 批量三条：勾选多条后一次性归档 / 换类别 / 从垃圾站恢复。
    /// 它们共用这个确认层（形状一样），但**执行**是 `ext_batch` 那边的并发逐条 ——
    /// 这里只负责问一句、把结果交回去。
    BatchArchive,
    BatchCategory,
    BatchRestore,
}

pub(crate) struct Confirm {
    pub(crate) kind: Kind,
    pub(crate) name: String,
    /// 垃圾站条目名 `<name>-<epochms>`。只有 `TrashPurge` 用得到 —— 真删是按条目来的，
    /// 按名字删会把同一个扩展的每一份卸载记录一起铲掉。
    pub(crate) entry: Option<String>,
    pub(crate) act: ConfirmAct,
    pub(crate) busy: bool,
    pub(crate) err: Option<String>,
    /// 批量三条的「N 项」：单条动作一直是 0，批量时是选择集的大小。
    pub(crate) batch_count: usize,
}

impl Confirm {
    pub(crate) fn title(&self) -> String {
        match self.act {
            ConfirmAct::Archive => format!("归档 {}？", self.name),
            ConfirmAct::Restore => format!("恢复 {}？", self.name),
            ConfirmAct::Purge => format!("真删 {}？", self.name),
            ConfirmAct::DiscardEdit => "有没存的改动".into(),
            ConfirmAct::PublishVariant => format!("发布变体 {}？", self.name),
            ConfirmAct::Unbind => format!("解绑变体 {}？", self.name),
            ConfirmAct::Prune => format!("清理变体 {}？", self.name),
            ConfirmAct::CategoryRemove => format!("删掉类别 {}？", self.name),
            ConfirmAct::TrashPurge => format!("彻底删除 {} 的这份副本？", self.name),
            // 回滚的标题带版本号，那份内容在 `ext_history::RollPlan` 里 —— 这里只兜一句，
            // 真渲染走 `render_roll_confirm`（460 宽 + 红框，与这里的三行版不同）。
            ConfirmAct::Rollback => format!("回到 {} 的某一版？", self.name),
            // 批量三条的文案要「N 项」——`name` 装的是类别（换类别那条），条数从选择集来。
            ConfirmAct::BatchArchive
            | ConfirmAct::BatchCategory
            | ConfirmAct::BatchRestore => crate::ext_batch::confirm_title(
                self.act,
                self.batch_count,
                &self.name,
            ),
        }
    }

    pub(crate) fn body(&self) -> String {
        match self.act {
            ConfirmAct::Archive => "会 git mv 到 .archive/ 并 commit + push —— 别人也看不见了。想回来点「恢复」，会按归档时记下的类别放回原位。".into(),
            ConfirmAct::Restore => "从 .archive/ 搬回原来的类别目录并 commit + push —— 回到「已发布」。".into(),
            ConfirmAct::Purge => "不可逆。会 git rm -r 掉归档区那份并 commit + push —— 恢复不了。".into(),
            ConfirmAct::DiscardEdit => "这些改动只在编辑器里，关掉就没了。".into(),
            ConfirmAct::PublishVariant => {
                "把变体分支推到远端（`variants/publish`）。主干不动，合不合由你在仓库里决定。".into()
            }
            ConfirmAct::Unbind => {
                "只从绑定表里划掉，工作树与分支都留着 —— 想回来得重新绑。".into()
            }
            ConfirmAct::Prune => {
                "删掉变体的工作树与分支。有没合的提交时引擎会拒（带 unmerged 列表），\
                 这条不替你强推。".into()
            }
            ConfirmAct::CategoryRemove => format!(
                "词表里划掉这一条，挂着它的{}的 category 也一并清成未分类。\
                 {}本身不动，随时能重新挂上。",
                self.kind.label(),
                self.kind.label()
            ),
            ConfirmAct::TrashPurge => {
                "只删垃圾站里的这一份，源码根和删除名单都不动。不可逆 —— 删完只能从 HEAD 装回。".into()
            }
            ConfirmAct::Rollback => {
                "盘上这个目录被覆盖成那一版的快照，不 commit、不 push —— 停在工作区等你点发布。".into()
            }
            ConfirmAct::BatchArchive
            | ConfirmAct::BatchCategory
            | ConfirmAct::BatchRestore => {
                crate::ext_batch::confirm_body(self.act, self.batch_count, &self.name)
            }
        }
    }

    pub(crate) fn yes(&self) -> &'static str {
        match self.act {
            ConfirmAct::Archive => "归档",
            ConfirmAct::Restore => "恢复",
            ConfirmAct::Purge => "真删",
            ConfirmAct::DiscardEdit => "不存，关掉",
            ConfirmAct::PublishVariant => "发布",
            ConfirmAct::Unbind => "解绑",
            ConfirmAct::Prune => "清理",
            ConfirmAct::CategoryRemove => "删类别",
            ConfirmAct::TrashPurge => "彻底删除",
            ConfirmAct::Rollback => "回到这版",
            // 批量三条的按钮文案带条数（「归档 N 项」），所以不从这里出 —— 见 `yes_label()`。
            ConfirmAct::BatchArchive
            | ConfirmAct::BatchCategory
            | ConfirmAct::BatchRestore => "确定",
        }
    }

    /// 按钮文案。批量要拼条数（`&'static str` 装不下），其余照旧用 `yes()`。
    pub(crate) fn yes_label(&self) -> String {
        if self.is_batch() {
            return crate::ext_batch::confirm_yes(self.act, self.batch_count);
        }
        self.yes().to_string()
    }

    /// 通用确认层要不要画成危险色。
    ///
    /// **回滚不在这一份名单里**：它的红取决于盘上有没有草稿（`ext_history::roll_is_danger`），
    /// 而草稿要现查 `repo_pending`。回滚的确认层也不走这条渲染（460 宽 + 红框，见
    /// `ext_history::render_roll_confirm`），所以这里给它非危险色只是兜底。
    pub(crate) fn danger(&self) -> bool {
        matches!(
            self.act,
            ConfirmAct::Purge
                | ConfirmAct::DiscardEdit
                | ConfirmAct::Prune
                | ConfirmAct::CategoryRemove
                | ConfirmAct::TrashPurge
        )
    }

    /// 批量三条共用一层确认：标题里那句「N 项」从这里来（`name` 只装类别）。
    pub(crate) fn is_batch(&self) -> bool {
        matches!(
            self.act,
            ConfirmAct::BatchArchive | ConfirmAct::BatchCategory | ConfirmAct::BatchRestore
        )
    }
}

// ── 纯函数（好单测）────────────────────────────────────────────────────

/// 闸门要问的那条路径：合仓后类别是目录，三个 op 都走私库的目录动作端点。
///
/// 给**具体仓名**而不是 `{repo}` 模板：`capability::feature_for_path` 按仓归功能面
/// （`v1/repos/skills/…` → Skills），模板形归不到任何一段，按钮会一直是灰的。
pub(crate) fn cat_write_path(section: Section) -> &'static str {
    match section {
        Section::Skills => "/v1/repos/skills/categories",
        Section::Prompts => "/v1/repos/prompts/categories",
        Section::Extensions => "/v1/repos/extend/categories",
    }
}

/// 类别输入框 → 词表。**单值**：合仓后类别是目录（`写作/长文` 是一条路径），
/// 逗号 / 空白都不再拆 —— 拆了就是两个假类别，或者「写作, 效率」静默只剩一个。
/// 类别输入 → 提交给引擎的数组。
///
/// **合仓后类别是目录、单值**（2026-12-08）：`写作/长文` 是一整条路径，不是两个词。
/// 所以这里不再按逗号 / 空格拆 —— 拆了会让「写作/长文」变成两个假类别，或者让
/// 「写作, 效率」静默只落第一个。空串 = 未分类（`[]`）。
pub(crate) fn parse_category(raw: &str) -> Vec<String> {
    let text = raw.trim();
    if text.is_empty() {
        Vec::new()
    } else {
        vec![text.to_owned()]
    }
}

/// 新建时**马上要落盘的内容**。照引擎 `createSkill` / `createPrompt` / `createExtension`
/// 的真实形状写，跟 demo 里那块预览一模一样：
///
/// - 技能：`SKILL.md`（frontmatter 里 `description`）+ `nous.json`（`summary` 是空串）
/// - 提示词：`PROMPT.md`（纯正文，**没有 frontmatter**）+ `nous.json`（`summary` 在这）
/// - 扩展：`nous.json` 清单 + `index.js` 空壳入口
pub(crate) fn landing_files(
    kind: Kind,
    name: &str,
    text: &str,
    category: &str,
    body: &str,
    root: &str,
) -> Vec<(String, String)> {
    let name = name.trim();
    let name = if name.is_empty() { "<name>" } else { name };
    let cats = parse_category(category);
    // 预览里的目录就是真落盘的目录：类别是目录（2026-12-08 合仓），
    // 未分类才落在 kind 根。预览少这一段就会比引擎多一层错觉。
    let dir = match cats.first() {
        Some(category) => format!(
            "{}/{}/{}/",
            root.trim_end_matches('/'),
            category.trim().trim_matches('/'),
            name
        ),
        None => format!("{}/{}/", root.trim_end_matches('/'), name),
    };

    // JSON 手拼而不是 `serde_json::to_string_pretty`：字段顺序要跟引擎一致，
    // 不然预览里的顺序会跟真落盘的对不上（引擎是 `{name, summary, category}`）。
    let cats_json = if cats.is_empty() {
        "[]".to_string()
    } else {
        let items: Vec<String> = cats
            .iter()
            .map(|c| format!("    {}", json_str(c)))
            .collect();
        format!("[\n{}\n  ]", items.join(",\n"))
    };

    match kind {
        Kind::Skill => {
            let desc = if text.trim().is_empty() {
                "<description>"
            } else {
                text.trim()
            };
            let sk = format!(
                "---\nname: {name}\ndescription: {}\n---\n\n# {name}\n",
                json_str(desc)
            );
            let manifest = format!(
                "{{\n  \"name\": {},\n  \"summary\": \"\",\n  \"category\": {}\n}}\n",
                json_str(name),
                cats_json
            );
            vec![
                (format!("{dir}SKILL.md"), sk),
                (format!("{dir}nous.json"), manifest),
            ]
        }
        Kind::Prompt => {
            let body = if body.trim().is_empty() {
                format!("# {name}\n")
            } else {
                body.to_string()
            };
            let manifest = format!(
                "{{\n  \"name\": {},\n  \"summary\": {},\n  \"category\": {}\n}}\n",
                json_str(name),
                json_str(text.trim()),
                cats_json
            );
            vec![
                (format!("{dir}PROMPT.md"), body),
                (format!("{dir}nous.json"), manifest),
            ]
        }
        Kind::Ext => {
            let summary = if text.trim().is_empty() {
                "<一句话说明>"
            } else {
                text.trim()
            };
            let cat_line = if cats.is_empty() {
                String::new()
            } else {
                format!(",\n  \"category\": {}", cats_json.replace('\n', "\n  "))
            };
            let manifest = format!(
                "{{\n  \"name\": {},\n  \"version\": \"0.1.0\",\n  \"file\": \"index.js\",\n  \"entry\": \"default\",\n  \"sections\": [],\n  \"summary\": {},\n  \"needs\": {{}}{cat_line}\n}}\n",
                json_str(name),
                json_str(summary)
            );
            // 真实入口文件前面是一大段注释（引擎的 SKELETON_JS），最后一行是这个；
            // 这里只摆那一行 —— 不把引擎的注释抄一份过来跟着烂。
            let js = format!(
                "// {name} —— {summary}\n// （引擎还会在文件头附一段上手注释，这里只摆最后一行）\nexport default ({{ defineExtension }}) => defineExtension({{ name: \"{name}\" }});\n"
            );
            vec![
                (format!("{dir}nous.json"), manifest),
                (format!("{dir}index.js"), js),
            ]
        }
    }
}

/// JSON 字符串字面量（只处理这几个仓会出现的字符：引号、反斜杠、换行、tab）。
fn json_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => {}
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// 提交前的兜底：只挡「必填项空着」这一种，别的错误话术归引擎。
pub(crate) fn missing_field(kind: Kind, name: &str, text: &str) -> Option<&'static str> {
    if name.trim().is_empty() {
        return Some(match kind {
            Kind::Skill => "技能名不能为空",
            Kind::Prompt => "模板名不能为空",
            Kind::Ext => "扩展名不能为空",
        });
    }
    if text.trim().is_empty() {
        return Some(match kind {
            Kind::Skill => "description 不能空 —— 模型靠它判断该不该用这条技能",
            Kind::Prompt => "summary 不能空 —— 人靠这一行决定选不选它",
            Kind::Ext => "一句话说明不能空 —— 卡片上就靠它认人",
        });
    }
    None
}

// ── 动作 ───────────────────────────────────────────────────────────────

impl Desktop {
    /// `Desk#13` 返工：等票的能力型端点在引擎声明前保持灰。
    /// 判定与理由只走 `capability.rs`；这里只负责「不发请求 + 把理由给人看」。
    pub(crate) fn resource_write_gate(&self, method: &'static str, path: &str) -> Option<String> {
        self.endpoint_disabled_reason(method, path)
    }

    /// 新建：三个仓各开一张表。**必填项不相同**，所以不是一张通用表。
    pub(crate) fn resource_new(&mut self, kind: Kind, window: &mut Window, cx: &mut Context<Self>) {
        let mut input = |ph: &'static str| cx.new(|cx| InputState::new(window, cx).placeholder(ph));

        let name = input(match kind {
            Kind::Skill => "weekly-digest",
            Kind::Prompt => "strict-review",
            Kind::Ext => "weekly-card",
        });
        let text = input(match kind {
            Kind::Skill => "把这几天的会议、邮件、聊天整理成一份周报",
            Kind::Prompt => "审查时按标准 + 规格两条轴走，不混成一股感觉",
            Kind::Ext => "把一周的提交整理成一张能贴出去的图",
        });
        let body = input("正文（可空；空着就落一个 # 名字 的标题）");
        let category = input("写作/长文（只写一个；空 = 未分类）");

        // 四个框都要在打字时重画右边那块预览 —— 没有订阅就只有一个静止的快照。
        let mut subs = Vec::new();
        for e in [&name, &text, &body, &category] {
            subs.push(cx.subscribe_in(e, window, |_, _, ev: &InputEvent, _, cx| {
                if matches!(ev, InputEvent::Change) {
                    cx.notify();
                }
            }));
        }

        self.resources.write_subs.extend(subs);
        self.resources.form = Some(NewForm {
            kind,
            name,
            text,
            body,
            category,
            busy: false,
            err: None,
        });
        self.resources.view = View::New;
        cx.notify();
    }

    /// 打开变体表单。两个入口共用：在册扩展给 `Bind`，变体行给 `Branch`。
    pub(crate) fn resource_open_variant(
        &mut self,
        mode: VariantMode,
        name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (id_default, branch_default) = match mode {
            // 变体 id 得是不重名的一眼能认的：`<本体>-copy` 是最省事又不至于撞车的默认值，
            // 撞了引擎会原话拒绝（重复 id），人到时改一个字符就行。
            VariantMode::Bind => (format!("{name}-copy"), String::new()),
            VariantMode::Branch => (name.clone(), self
                .resources
                .ext_view()
                .and_then(|v| v.variants)
                .and_then(|vs| vs.family("extend").find(|(id, _)| *id == &name).map(|(_, b)| b.branch.clone()))
                .unwrap_or_default()),
        };
        let mut subs = Vec::new();
        let mut input = |ph: &'static str, value: String, cx: &mut Context<Self>, subs: &mut Vec<Subscription>| {
            let state = cx.new(|cx| InputState::new(window, cx).placeholder(ph).default_value(value));
            subs.push(cx.subscribe_in(&state, window, |_, _, ev: &InputEvent, _, cx| {
                if matches!(ev, InputEvent::Change) {
                    cx.notify();
                }
            }));
            state
        };
        let id = input("变体 id（目录 / 分支都用它）", id_default, cx, &mut subs);
        let branch = input("新分支名（main / master / HEAD 不行）", branch_default, cx, &mut subs);
        self.resources.write_subs.extend(subs);
        self.resources.variant = Some(VariantForm {
            mode,
            name,
            id,
            branch,
            busy: false,
            err: None,
        });
        self.resources.view = View::Variant;
        cx.notify();
    }

    pub(crate) fn resource_open_category(
        &mut self,
        name: String,
        current: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("类别，空着就是清空")
                .default_value(current.unwrap_or_default())
        });
        let sub = cx.subscribe_in(&input, window, |_, _, ev: &InputEvent, _, cx| {
            if matches!(ev, InputEvent::Change) {
                cx.notify();
            }
        });
        self.resources.write_subs.push(sub);
        self.resources.category = Some(CategoryForm {
            name,
            input,
            busy: false,
            err: None,
        });
        self.resources.view = View::Category;
        cx.notify();
    }

    pub(crate) fn resource_cancel_category(&mut self, cx: &mut Context<Self>) {
        self.resources.category = None;
        self.resources.view = View::Browse;
        cx.notify();
    }

    pub(crate) fn resource_submit_category(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(engine) = self.engine.clone() else {
            self.notify("还没连上引擎", NoticeKind::Error, cx);
            return;
        };
        if let Some(reason) = self.resource_write_gate("POST", "/v1/extensions/category") {
            self.notify(reason, NoticeKind::Error, cx);
            return;
        }
        let Some(form) = self.resources.category.as_ref() else { return };
        let name = form.name.clone();
        let raw = form.input.read(cx).value().trim().to_string();
        // 空串 = 清空；非空就原样交给引擎（它的词表会自己补父类别）。
        let category = if raw.is_empty() { None } else { Some(raw) };
        if let Some(f) = self.resources.category.as_mut() {
            f.busy = true;
            f.err = None;
        }
        cx.notify();

        cx.spawn_in(window, async move |this, cx| {
            let Some(handle) = crate::TOKIO.get().cloned() else { return };
            let shown = category.clone();
            let res = handle
                .spawn(async move {
                    let cat = category.as_deref();
                    engine.ext_category(&name, cat).await
                })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                let Some(f) = this.resources.category.as_mut() else { return };
                f.busy = false;
                match res {
                    Ok(Ok(_)) => {
                        this.resources.category = None;
                        this.resources.view = View::Browse;
                        this.load_resources(true, cx);
                        this.notify(
                            match shown.as_deref() {
                                Some(c) => format!("类别改成 {c}"),
                                None => "类别清空了".to_string(),
                            },
                            NoticeKind::Info,
                            cx,
                        );
                        let _ = window;
                    }
                    Ok(Err(e)) => f.err = Some(format!("{e}")),
                    Err(e) => f.err = Some(format!("任务挂了：{e}")),
                }
                cx.notify();
            });
        })
        .detach();
    }

    // ── 类别：两档 + 就地改名 / 右键删除（三段同一套）────────────

    /// 换档：系统 ↔ 类别。这是**视图过滤**，不是导航 —— 不动选中、不动窄窗层级。
    /// 但要把这一档的临时状态收掉：菜单属于上一档的那一行，输入框同理。
    pub(crate) fn resource_scope(&mut self, scope: CatScope, cx: &mut Context<Self>) {
        let slot = self.resources.slot();
        if self.resources.scope[slot] == scope {
            return;
        }
        self.resources.scope[slot] = scope;
        self.resources.cat_menu = None;
        self.resources.cat_rename = None;
        self.resources.cat[slot] = None;
        cx.notify();
    }

    pub(crate) fn resource_cat_menu(&mut self, path: String, x: f32, y: f32, cx: &mut Context<Self>) {
        self.resources.cat_menu = Some(CatMenu { path, x, y });
        self.resources.cat_rename = None;
        cx.notify();
    }

    pub(crate) fn resource_cat_menu_close(&mut self, cx: &mut Context<Self>) {
        if self.resources.cat_menu.take().is_some() {
            cx.notify();
        }
    }

    /// 就地改名：那一行变成输入框。名字带进去、光标全选 —— 接着敲就是改。
    pub(crate) fn resource_cat_rename_start(
        &mut self,
        path: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let value = path.clone();
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("新名字")
                .default_value(value)
        });
        self.wire_cat_input(input.clone(), window, cx);
        input.update(cx, |st, cx| st.focus(window, cx));
        self.resources.cat_menu = None;
        self.resources.cat_rename = Some(CatRename {
            from: path,
            input,
            err: None,
            busy: false,
        });
        cx.notify();
    }

    /// 就地新增：同一行的空白版（`from` 为空 = 这次是 `add`）。
    pub(crate) fn resource_cat_add_start(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.resources.cat_rename.is_some() {
            return;
        }
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("新类别名"));
        self.wire_cat_input(input.clone(), window, cx);
        input.update(cx, |st, cx| st.focus(window, cx));
        self.resources.cat_rename = Some(CatRename {
            from: String::new(),
            input,
            err: None,
            busy: false,
        });
        cx.notify();
    }

    /// 输入框的订阅：改字重画；回车提交。**回车必须订阅在输入框自己的事件上** ——
    /// 挂在祖先的 `on_key_down` 会被输入框的 key binding 先吃掉（`坑.md` 72 同一族）。
    fn wire_cat_input(
        &mut self,
        input: Entity<InputState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let sub = cx.subscribe_in(&input, window, |this, _, ev: &InputEvent, window, cx| match ev {
            InputEvent::Change => cx.notify(),
            InputEvent::PressEnter { .. } => this.resource_cat_rename_submit(window, cx),
            _ => {}
        });
        self.resources.write_subs.push(sub);
    }

    pub(crate) fn resource_cat_rename_cancel(&mut self, cx: &mut Context<Self>) {
        if self.resources.cat_rename.take().is_some() {
            cx.notify();
        }
    }

    pub(crate) fn resource_cat_rename_submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(rn) = self.resources.cat_rename.as_ref() else { return };
        if rn.busy {
            return;
        }
        let from = rn.from.clone();
        let to = rn.input.read(cx).value().trim().to_string();
        if to.is_empty() {
            if let Some(rn) = self.resources.cat_rename.as_mut() {
                rn.err = Some("名字不能空".into());
            }
            cx.notify();
            return;
        }
        // 没改就当取消：别发一条「把 A 改成 A」的请求去撞引擎的幂等。
        if !from.is_empty() && to == from {
            self.resource_cat_rename_cancel(cx);
            return;
        }
        let _ = window;
        self.cat_write(
            if from.is_empty() { "add" } else { "rename" },
            from,
            Some(to),
            cx,
        );
    }

    /// 删类别不可逆（挂着它的条目会被清成未分类），先过确认层 —— 跟归档 / 真删同一层，
    /// 全仓只有一套确认框（用户 2026-11-28 选的 B：改名就地、删除过层）。
    pub(crate) fn resource_ask_cat_remove(&mut self, path: String, cx: &mut Context<Self>) {
        let kind = self.section_kind();
        self.resources.cat_menu = None;
        self.resources.confirm = Some(Confirm {
            kind,
            name: path,
            entry: None,
            act: ConfirmAct::CategoryRemove,
            busy: false,
            err: None,
            batch_count: 0,
        });
        cx.notify();
    }

    pub(crate) fn section_kind(&self) -> Kind {
        match self.resources.section {
            Section::Skills => Kind::Skill,
            Section::Prompts => Kind::Prompt,
            Section::Extensions => Kind::Ext,
        }
    }

    /// 词表写操作（`add` / `rename` / `remove`）的唯一出口。三段各走各的端点：
    /// 技能 / 提示词是 `POST /v1/presets/{section}/categories`，扩展是
    /// `POST /v1/extensions/categories` —— 两边回包形状不同，但**词表语义相同**
    /// （改名 / 删会连带改写挂着它的条目），所以 UI 一套、请求分派在这里。
    fn cat_write(
        &mut self,
        op: &'static str,
        from: String,
        to: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let Some(engine) = self.engine.clone() else {
            if let Some(rn) = self.resources.cat_rename.as_mut() {
                rn.err = Some("还没连上引擎".into());
                rn.busy = false;
            }
            self.notify("还没连上引擎", NoticeKind::Error, cx);
            cx.notify();
            return;
        };
        let section = self.resources.section;
        if let Some(reason) = self.resource_write_gate("POST", cat_write_path(section)) {
            if let Some(rn) = self.resources.cat_rename.as_mut() {
                rn.err = Some(reason.clone());
            }
            self.notify(reason, NoticeKind::Error, cx);
            cx.notify();
            return;
        }
        if let Some(rn) = self.resources.cat_rename.as_mut() {
            rn.busy = true;
            rn.err = None;
        }
        cx.notify();

        let (n, shown, echo) = (from.clone(), to.clone(), to.clone());
        cx.spawn(async move |this, cx| {
            let Some(handle) = crate::TOKIO.get().cloned() else { return };
            let (call_from, call_to) = (from.clone(), to.clone());
            let res = handle
                .spawn(async move {
                    let to = call_to.as_deref();
                    // 合仓后类别就是目录：三个 op 都走私库的目录动作端点
                    // （`/v1/repos/{repo}/categories`），不再借模板系统那份词表
                    // （`/v1/presets/{section}/categories` 只认 Nous-Template 的段）。
                    let repo = match section {
                        Section::Skills => "skills",
                        Section::Prompts => "prompts",
                        Section::Extensions => "extend",
                    };
                    engine.repo_categories(repo, op, &call_from, to).await
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if let Some(rn) = this.resources.cat_rename.as_mut() {
                    rn.busy = false;
                }
                match res {
                    Ok(Ok(ext)) => {
                        // 目录动作的回执：`moved` 是被挪了目录的条目名。
                        let affected = ext
                            .get("moved")
                            .and_then(|a| a.as_array())
                            .map(|a| a.len())
                            .unwrap_or(0);
                        this.resources.cat_rename = None;
                        let label = this.resources.section.label();
                        let msg = match (op, shown.as_deref()) {
                            ("add", _) => format!("{label}段加了类别 {}", echo.clone().unwrap_or_default()),
                            ("rename", Some(to)) => {
                                if affected > 0 {
                                    format!("类别 {n} 改成 {to}，{affected} 条跟着改")
                                } else {
                                    format!("类别 {n} 改成 {to}")
                                }
                            }
                            _ => format!("词表更新了（{op}）"),
                        };
                        // 改名 / 删除会连带改写条目的 category —— 本地那份缓存已经过时。
                        this.load_resources(true, cx);
                        this.notify(msg, NoticeKind::Info, cx);
                    }
                    Ok(Err(e)) => {
                        if let Some(rn) = this.resources.cat_rename.as_mut() {
                            rn.err = Some(format!("{e}"));
                        }
                    }
                    Err(e) => {
                        if let Some(rn) = this.resources.cat_rename.as_mut() {
                            rn.err = Some(format!("任务挂了：{e}"));
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    // ── 垃圾站 ────────────────────────────────────────────────────

    pub(crate) fn resource_open_trash(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // 打开就重拉：这一页的价值全在「刚卸载的那份在不在」，拿旧缓存等于骗人。
        self.resources.view = View::Trash;
        // 换页先退出批量选择：留着上一次勾的那些，下一页底部条会写着「3 项已选」而
        // 那三行根本不在这页上（2026-12-05 定：退出不动数据，只清选择）。
        self.resources.batch.exit();
        self.load_resources(true, cx);
        let _ = window;
        cx.notify();
    }

    pub(crate) fn resource_close_trash(&mut self, cx: &mut Context<Self>) {
        self.resources.view = View::Browse;
        self.resources.batch.exit();
        // 回来时重拉一次：垃圾站里装回来的那条要出现在清单上、卸载掉的要从清单上消失。
        // 不拉就是两张图：左边写着「启用中」，右边引擎里其实是「本机没装」。
        self.load_resources(true, cx);
        cx.notify();
    }

    pub(crate) fn resource_trash_install(&mut self, name: String, window: &mut Window, cx: &mut Context<Self>) {
        self.resource_ext_apply(name, true, window, cx);
    }

    pub(crate) fn resource_trash_ask_purge(
        &mut self,
        name: String,
        entry: String,
        cx: &mut Context<Self>,
    ) {
        self.resources.confirm = Some(Confirm {
            kind: Kind::Ext,
            name,
            entry: Some(entry),
            act: ConfirmAct::TrashPurge,
            busy: false,
            err: None,
            batch_count: 0,
        });
        cx.notify();
    }

    pub(crate) fn resource_cancel_variant(&mut self, cx: &mut Context<Self>) {
        self.resources.variant = None;
        self.resources.view = View::Browse;
        cx.notify();
    }

    // ── 变体 ──────────────────────────────────────────────────────

    pub(crate) fn resource_submit_variant(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(engine) = self.engine.clone() else {
            self.notify("还没连上引擎", NoticeKind::Error, cx);
            return;
        };
        let Some(form) = self.resources.variant.as_ref() else { return };
        let mode = form.mode;
        let gate = match mode {
            VariantMode::Bind => "/v1/repos/extend/variants/bind",
            VariantMode::Branch => "/v1/repos/extend/variants/branch",
        };
        if let Some(reason) = self.resource_write_gate("POST", gate) {
            self.notify(reason, NoticeKind::Error, cx);
            return;
        }
        let name = form.name.clone();
        let id = form.id.read(cx).value().trim().to_string();
        let branch = form.branch.read(cx).value().trim().to_string();
        let (id, branch) = (id, branch);
        let problem = match mode {
            VariantMode::Bind if id.is_empty() => Some("变体 id 不能空"),
            VariantMode::Branch if branch.is_empty() => Some("分支名不能空"),
            VariantMode::Branch if matches!(branch.as_str(), "main" | "master" | "HEAD") => {
                Some("主干分支不许当变体分支（main / master / HEAD）")
            }
            _ => None,
        };
        if let Some(msg) = problem {
            if let Some(f) = self.resources.variant.as_mut() {
                f.err = Some(msg.to_string());
            }
            cx.notify();
            return;
        }
        if let Some(f) = self.resources.variant.as_mut() {
            f.busy = true;
            f.err = None;
        }
        cx.notify();

        cx.spawn_in(window, async move |this, cx| {
            let Some(handle) = crate::TOKIO.get().cloned() else { return };
            let (op, body) = match mode {
                VariantMode::Bind => (
                    "bind",
                    serde_json::json!({ "id": id, "paths": [name] }),
                ),
                VariantMode::Branch => (
                    "branch",
                    serde_json::json!({ "id": id, "branch": branch }),
                ),
            };
            let res = handle
                .spawn(async move { engine.variant_op("extend", op, &body).await })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                let Some(f) = this.resources.variant.as_mut() else { return };
                f.busy = false;
                match res {
                    Ok(Ok(_)) => {
                        this.resources.variant = None;
                        this.resources.view = View::Browse;
                        this.resources.selected = None;
                        this.load_resources(true, cx);
                        this.notify(
                            match mode {
                                VariantMode::Bind => "变体开好了（新工作树在自己的分支上）",
                                VariantMode::Branch => "分支换了（工作树跟着切）",
                            },
                            NoticeKind::Info,
                            cx,
                        );
                        let _ = window;
                    }
                    Ok(Err(e)) => f.err = Some(format!("{e}")),
                    Err(e) => f.err = Some(format!("任务挂了：{e}")),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn resource_cancel_new(&mut self, cx: &mut Context<Self>) {
        self.resources.form = None;
        self.resources.view = View::Browse;
        cx.notify();
    }

    /// 提交新建。成功之后：刷新清单 → 选中新条目 → 停在「未发布」，**不发布**。
    pub(crate) fn resource_submit_new(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(engine) = self.engine.clone() else {
            self.notify("还没连上引擎", NoticeKind::Error, cx);
            return;
        };
        let Some(form) = self.resources.form.as_ref() else { return };
        let kind = form.kind;
        if let Some(reason) = self.resource_write_gate("POST", &format!("/v1/{}/create", kind.repo().key())) {
            self.notify(reason, NoticeKind::Error, cx);
            return;
        }
        let name = form.name.read(cx).value().trim().to_string();
        let text = form.text.read(cx).value().trim().to_string();
        let body = form.body.read(cx).value().to_string();
        let category = parse_category(form.category.read(cx).value().as_ref());

        if let Some(msg) = missing_field(kind, &name, &text) {
            if let Some(f) = self.resources.form.as_mut() {
                f.err = Some(msg.to_string());
            }
            cx.notify();
            return;
        }
        if let Some(f) = self.resources.form.as_mut() {
            f.busy = true;
            f.err = None;
        }
        cx.notify();

        cx.spawn_in(window, async move |this, cx| {
            let Some(handle) = crate::TOKIO.get().cloned() else {
                return;
            };
            let repo = kind.repo();
            let (n, d) = (name.clone(), text.clone());
            let eng = engine.clone();
            let res = handle
                .spawn(async move {
                    match kind {
                        Kind::Skill => {
                            eng.skill_create(&NewSkill {
                                    name: n,
                                    description: d,
                                    category,
                                })
                                .await
                        }
                        Kind::Prompt => {
                            eng.prompt_create(&NewPrompt {
                                    name: n,
                                    summary: d,
                                    category,
                                    body: (!body.trim().is_empty()).then_some(body),
                                })
                                .await
                        }
                        Kind::Ext => {
                            eng.extension_create(&NewExtension {
                                    name: n,
                                    summary: d,
                                    category,
                                })
                                .await
                        }
                    }
                })
                .await;

            let _ = this.update_in(cx, |this, window, cx| {
                let Some(f) = this.resources.form.as_mut() else { return };
                match res {
                    Ok(Ok(_)) => {
                        f.busy = false;
                        this.resources.form = None;
                        this.resources.view = View::Browse;
                        this.resources.selected =
                            Some(match kind.repo() {
                                Repo::Skills => Selected::Skill(name.clone()),
                                Repo::Prompts => Selected::Prompt(name.clone()),
                                Repo::Extensions => Selected::Ext(name.clone()),
                            });
                        // 清单重拉：新条目要出现在列表里，计数 / 类别树也跟着变。
                        this.load_resources(true, cx);
                        this.notify(
                            format!("建好了：{name} · 未发布（只在这台机器上看得见）"),
                            NoticeKind::Info,
                            cx,
                        );
                        // 提示词建完直接进编辑器：它的主要内容就是正文，落在页面上等一句话没有意义。
                        if kind == Kind::Prompt {
                            this.resource_open_edit(window, cx);
                        }
                        let _ = repo;
                    }
                    Ok(Err(e)) => {
                        f.busy = false;
                        f.err = Some(format!("{e}"));
                    }
                    Err(e) => {
                        f.busy = false;
                        f.err = Some(format!("任务挂了：{e}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 打开整页编辑器：先拉文件清单，再读正文文件。
    pub(crate) fn resource_open_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let repo = self.resources.selected.as_ref()
            .map(|s| s.kind_of().repo().key()).unwrap_or("skills");
        if let Some(reason) = self.resource_write_gate("GET", &format!("/v1/{repo}/files")) {
            self.notify(reason, NoticeKind::Error, cx);
            return;
        }
        let Some(engine) = self.engine.clone() else {
            self.notify("还没连上引擎", NoticeKind::Error, cx);
            return;
        };
        let Some(sel) = self.resources.selected.clone() else { return };
        let kind = sel.kind_of();
        let name = sel.name_of().to_string();

        let editor = cx.new(|cx| TextareaState::new(window, cx).placeholder("正文…"));
        // 订阅要**收起来**（丢弃 = 立刻取消，编辑器里打字就不会重画了）。
        let sub = cx.subscribe_in(&editor, window, |_, _, ev: &InputEvent, _, cx| {
            if matches!(ev, InputEvent::Change) {
                cx.notify();
            }
        });
        self.resources.write_subs.push(sub);

        self.resources.edit = Some(EditSession {
            kind,
            name: name.clone(),
            files: Vec::new(),
            active: kind.primary_file().to_string(),
            editor,
            etag: String::new(),
            saved: String::new(),
            loading: true,
            busy: false,
            err: None,
        });
        self.resources.view = View::Edit;
        cx.notify();

        cx.spawn_in(window, async move |this, cx| {
            let Some(handle) = crate::TOKIO.get().cloned() else { return };
            let repo = kind.repo().key();
            let (n, first) = (name.clone(), kind.primary_file().to_string());
            let res = handle
                .spawn(async move {
                    let list = engine.resource_file_list(repo, &n).await?;
                    // 清单里没有主文件（比如扩展只留了 nous.json）就退回清单第一行。
                    let active = if list.files.iter().any(|f| f.path == first) {
                        first
                    } else {
                        list.ordered()
                            .first()
                            .map(|f| f.path.clone())
                            .unwrap_or(first)
                    };
                    let file = engine.resource_file_read(repo, &n, &active).await?;
                    Ok::<_, nous_engine::EngineError>((list.files, active, file))
                })
                .await;

            let _ = this.update_in(cx, |this, window, cx| {
                let Some(e) = this.resources.edit.as_mut() else { return };
                match res {
                    Ok(Ok((files, active, file))) => {
                        e.loading = false;
                        e.files = files;
                        e.active = active;
                        e.etag = file.etag;
                        e.saved = file.text.clone();
                        e.editor.update(cx, |s, cx| {
                            s.set_value(file.text, window, cx);
                        });
                    }
                    Ok(Err(err)) => {
                        e.loading = false;
                        e.err = Some(format!("{err}"));
                    }
                    Err(err) => {
                        e.loading = false;
                        e.err = Some(format!("任务挂了：{err}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 切到另一个文件：先读，读到才改 `active`（不然点了个打不开的会白丢当前正文）。
    pub(crate) fn resource_pick_file(
        &mut self,
        path: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(engine) = self.engine.clone() else { return };
        let Some(e) = self.resources.edit.as_ref() else { return };
        if e.active == path {
            return;
        }
        let (kind, name) = (e.kind, e.name.clone());
        // 有未存的改动就先存下来再换文件 —— 换文件不该等于「悄悄丢掉刚才写的」。
        let current = e.editor.read(cx).value().to_string();
        let dirty = e.dirty(&current);
        let (etag, old_path) = (e.etag.clone(), e.active.clone());
        let current_saved = current.clone();

        cx.spawn_in(window, async move |this, cx| {
            let Some(handle) = crate::TOKIO.get().cloned() else { return };
            let repo = kind.repo().key();
            let eng = engine.clone();
            let saved = if dirty {
                let (n, p, txt, base) = (name.clone(), old_path, current, etag);
                Some(handle.spawn(async move {
                    eng.resource_save(
                            repo,
                            &SaveFile { name: &n, path: &p, text: &txt, base: Some(&base) },
                        )
                        .await
                }).await)
            } else {
                None
            };
            let (n2, p2) = (name.clone(), path.clone());
            let read = handle
                .spawn(async move { engine.resource_file_read(repo, &n2, &p2).await })
                .await;

            let _ = this.update_in(cx, |this, window, cx| {
                let Some(e) = this.resources.edit.as_mut() else { return };
                // 先写的那个文件成功了就把 etag 记下来，免得下次又撞。
                if let Some(Ok(Ok(_))) = saved {
                    e.saved = current_saved;
                }
                match read {
                    Ok(Ok(file)) => {
                        e.active = path;
                        e.etag = file.etag;
                        e.saved = file.text.clone();
                        e.err = None;
                        e.editor.update(cx, |s, cx| {
                            s.set_value(file.text, window, cx);
                        });
                    }
                    Ok(Err(err)) => e.err = Some(format!("{err}")),
                    Err(err) => e.err = Some(format!("任务挂了：{err}")),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 存草稿：只落盘、不提交。
    pub(crate) fn resource_save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let repo = self.resources.edit.as_ref().map(|e| e.kind.repo().key()).unwrap_or("skills");
        if let Some(reason) = self.resource_write_gate("PUT", &format!("/v1/{repo}/file")) {
            self.notify(reason, NoticeKind::Error, cx);
            return;
        }
        let Some(engine) = self.engine.clone() else { return };
        let Some(e) = self.resources.edit.as_ref() else { return };
        let (kind, name, path) = (e.kind, e.name.clone(), e.active.clone());
        let text = e.editor.read(cx).value().to_string();
        let etag = e.etag.clone();
        if !e.dirty(&text) {
            return;
        }
        if let Some(e) = self.resources.edit.as_mut() {
            e.busy = true;
            e.err = None;
        }
        cx.notify();

        cx.spawn_in(window, async move |this, cx| {
            let Some(handle) = crate::TOKIO.get().cloned() else { return };
            let repo = kind.repo().key();
            let (n, p, base) = (name.clone(), path.clone(), etag.clone());
            let (txt, txt2) = (text.clone(), text.clone());
            let (cache_name, cache_path, cache_text) =
                (name.clone(), path.clone(), text.clone());
            let res = handle
                .spawn(async move {
                    engine
                        .resource_save(
                            repo,
                            &SaveFile { name: &n, path: &p, text: &txt, base: Some(&base) },
                        )
                        .await
                })
                .await;

            let _ = this.update(cx, |this, cx| {
                // Desk#70：正文索引跟着换 —— 写端点回的新 etag 顺手当缓存锚，
                // 不主动重校验（写的人就是本页）。拿不到新 etag 就整条失效，下次搜再拉。
                let mut cache_etag: Option<String> = None;
                if let Some(e) = this.resources.edit.as_mut() {
                    e.busy = false;
                    match res {
                        Ok(Ok(v)) => {
                            e.saved = txt2.clone();
                            // 引擎回 `{etag}` 就换上；没回就留着旧的（下次写会 409，比静默覆盖好）。
                            if let Some(new_etag) = v.get("etag").and_then(|x| x.as_str()) {
                                e.etag = new_etag.to_string();
                                cache_etag = Some(new_etag.to_string());
                            }
                            e.err = None;
                            this.notify("存好了（只写盘，还没提交）", NoticeKind::Info, cx);
                        }
                        Ok(Err(err)) => e.err = Some(format!("{err}")),
                        Err(err) => e.err = Some(format!("任务挂了：{err}")),
                    }
                }
                // 槽位按**编辑的这一条**算（不是按当前段）：缓存是按段存的，
                // 拿错段写进去等于给别人的索引塞一份不属于它的正文。
                let slot = kind.slot();
                this.resources.bodies[slot].after_write(
                    &cache_name,
                    &cache_path,
                    &cache_text,
                    cache_etag.as_deref(),
                );
                cx.notify();
            });
        })
        .detach();
    }

    /// 关编辑器：脏了就问一句，别让人一失手丢掉刚写的。
    pub(crate) fn resource_close_edit(&mut self, cx: &mut Context<Self>) {
        let dirty = self.resources.edit.as_ref().is_some_and(|e| {
            let cur = e.editor.read(cx).value().to_string();
            e.dirty(&cur)
        });
        if dirty {
            let (kind, name) = self
                .resources
                .edit
                .as_ref()
                .map(|e| (e.kind, e.name.clone()))
                .unwrap_or((Kind::Skill, String::new()));
            self.resources.confirm = Some(Confirm {
                kind,
                name,
                entry: None,
                act: ConfirmAct::DiscardEdit,
                busy: false,
                err: None,
                batch_count: 0,
            });
        } else {
            self.resources.edit = None;
            self.resources.view = View::Browse;
        }
        cx.notify();
    }

    /// 打开发布入口。**入口只有仓片抽屉**（仓库级清单）—— 这里只把它拉开并停在
    /// 当前段那个仓上，不跳整页、不清已勾选的。
    ///
    /// 以前这里是「整页发布面板」的入口（`PublishState::default()` + `View::Publish`），
    /// 于是每次点一下都把别处勾好的选择清掉。现在发布是仓片上方那张抽屉
    /// （`render_publish_drawer`），历史页的「发布这次回滚 ›」也走到这里。
    pub(crate) fn resource_open_publish(&mut self, cx: &mut Context<Self>) {
        self.resources.publish.open = true;
        self.resources.publish.tab = self.resources.section.repo();
        self.resources.publish.unit = None;
        // 不在这里拉清单：这条没有 window，拉不了探针；`render_publish_drawer`
        // 画的时候会补一次（`ensure_repo_probe` 有缓存，重复调不重发）。
        cx.notify();
    }

    /// 发布**一个**仓（整仓一发）。三个仓各走各的，谁失败只染谁。
    ///
    /// 现在只有历史页的回滚横幅还走它（`ext_history_publish`）：「发布这次回滚」
    /// 要的是把整个仓推出去，不是挑几项。仓片抽屉与详情右上角都改走
    /// `repo_commit`（只提交点名的路径），见 `resource_publish_selected` /
    /// `resource_publish_one`。
    pub(crate) fn resource_publish(&mut self, repo: Repo, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(reason) = self.resource_write_gate("POST", &format!("/v1/{}/publish", repo.key())) {
            self.notify(reason, NoticeKind::Error, cx);
            return;
        }
        let Some(engine) = self.engine.clone() else {
            self.notify("还没连上引擎", NoticeKind::Error, cx);
            return;
        };
        let i = PublishState::idx(repo);
        self.resources.publish.busy[i] = true;
        self.resources.publish.err[i] = None;
        cx.notify();

        cx.spawn_in(window, async move |this, cx| {
            let Some(handle) = crate::TOKIO.get().cloned() else { return };
            let res = handle
                .spawn(async move {
                    // 整仓发布同样吃网络重试（`publish_entry` 重放只推，不落第二条提交）。
                    publish_retry(|| {
                        let engine = engine.clone();
                        async move { engine.resource_publish(repo.key(), None).await }
                    })
                    .await
                })
                .await;

            let _ = this.update_in(cx, |this, window, cx| {
                this.resources.publish.busy[i] = false;
                match res {
                    Ok(Ok(v)) => {
                        this.resources.publish.done[i] = true;
                        // Desk#67 评审 C3：**发布成功之后**才收蓝色回滚横幅。
                        // 点「发布这次回滚 ›」就清是错的：一进发布面板横幅与「撤销」都没了，
                        // 发布失败 / 取消之后也回不来。只在成功这条分支清，而且只清扩展仓
                        // （技能 / 提示词的发布与回滚无关）。
                        if repo == Repo::Extensions {
                            this.resources.hist.after_publish(repo, true);
                        }
                        // 引擎回的 warnings（比如「未发布的那几条没跟着这次提交走」）原样带上。
                        let warn = v
                            .get("warnings")
                            .and_then(|w| w.as_array())
                            .map(|a| {
                                a.iter()
                                    .filter_map(|x| x.as_str())
                                    .collect::<Vec<_>>()
                                    .join(" · ")
                            })
                            .unwrap_or_default();
                        this.notify(
                            if warn.is_empty() {
                                format!("{}仓：已提交并推送", repo.label())
                            } else {
                                format!("{}仓：已推送，但 {warn}", repo.label())
                            },
                            NoticeKind::Info,
                            cx,
                        );
                        this.load_resources(true, cx);
                        let _ = window;
                    }
                    Ok(Err(e)) => this.resources.publish.err[i] = Some(format!("{e}")),
                    Err(e) => this.resources.publish.err[i] = Some(format!("任务挂了：{e}")),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 装 / 卸：不是「装进来的包」，是「这台带不带它」。引擎装完会立刻重装注册表，
    /// 所以这里也跟着重拉清单 —— 不然页面说装着、会话里没有，两份真相就这么长出来。
    pub(crate) fn resource_ext_toggle(
        &mut self,
        install: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(sel) = self.resources.selected.clone() else { return };
        let name = sel.name_of().to_string();
        self.resource_ext_apply(name, install, window, cx);
    }

    /// 装 / 卸某个**指定**扩展。垃圾站里的「装回来」也要走这条路 ——
    /// 那一页没有 `selected`（垃圾站条目不是清单里的扩展），不能靠选中态传名字。
    pub(crate) fn resource_ext_apply(
        &mut self,
        name: String,
        install: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(engine) = self.engine.clone() else {
            self.notify("还没连上引擎", NoticeKind::Error, cx);
            return;
        };
        let op = if install { "install" } else { "uninstall" };
        let body = serde_json::json!({ "name": name });

        cx.spawn_in(window, async move |this, cx| {
            let Some(handle) = crate::TOKIO.get().cloned() else { return };
            let reload_engine = engine.clone();
            let res = handle
                .spawn(async move { engine.resource_op("extensions", op, &body).await })
                .await;

            // 装 / 卸是盘面动作，注册表要引擎自己重装一次才算数
            // （`POST /v1/extensions/reload`）。以前那句「引擎装完会立刻重装」是新内核
            // 之前的行为，现在要显式喊；不喊就是「页面说装着、会话里没有」。
            let reload = match &res {
                Ok(Ok(_)) => Some(reload_engine.ext_reload().await),
                _ => None,
            };

            let _ = this.update_in(cx, |this, window, cx| {
                match res {
                    Ok(Ok(_)) => {
                        this.notify(
                            match (install, reload.map(|r| r.is_ok())) {
                                (true, Some(true)) => format!("装上了 {name} —— 注册表已重装（优先从垃圾站取回）"),
                                (true, _) => format!("装上了 {name}（重装注册表没成功，清单可能还是旧的）"),
                                (false, _) => format!("卸载了 {name} —— 目录搬进垃圾站（data/extend-trash），装回来优先拿它"),
                            },
                            NoticeKind::Info,
                            cx,
                        );
                        this.load_resources(true, cx);
                        // Desk-A9 判据 4：注册表发布后重探 capabilities ——
                        // agent.extensions 随注册表变化，入口开关下一帧自动对齐。
                        this.refresh_capabilities(cx);
                    }
                    // 核心三条卸载会被引擎 403 挡回来：把原话显示出来，不自己编一句。
                    Ok(Err(e)) => this.notify(format!("{e}"), NoticeKind::Error, cx),
                    Err(e) => this.notify(format!("任务挂了：{e}"), NoticeKind::Error, cx),
                }
                let _ = window;
                cx.notify();
            });
        })
        .detach();
    }

    /// 重载：按盘上现状重装注册表（`POST /v1/extensions/reload`）。
    ///
    /// 为什么要有这个按钮：扩展是「盘上目录 + 运行中的进程」，手工放了文件 / 改了清单
    /// 之后，不喊一次运行时根本不知道。以前只能重启引擎 —— 那会把会话一起带走。
    pub(crate) fn resource_ext_reload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(reason) = self.resource_write_gate("POST", "/v1/extensions/reload") {
            self.notify(reason, NoticeKind::Error, cx);
            return;
        }
        let Some(engine) = self.engine.clone() else {
            self.notify("还没连上引擎", NoticeKind::Error, cx);
            return;
        };
        cx.spawn_in(window, async move |this, cx| {
            let Some(handle) = crate::TOKIO.get().cloned() else { return };
            let res = handle.spawn(async move { engine.ext_reload().await }).await;
            let _ = this.update_in(cx, |this, window, cx| {
                match res {
                    Ok(Ok(v)) => {
                        let n = v
                            .get("reloaded")
                            .and_then(|x| x.as_array())
                            .map(|rows| rows.len())
                            .unwrap_or(0);
                        this.notify(format!("重载完成：{n} 条"), NoticeKind::Info, cx);
                        this.load_resources(true, cx);
                        // Desk-A9 判据 4：reload 是注册表发布的引擎动作 ——
                        // capabilities 可能跟着变，重探一次让入口开关同步。
                        this.refresh_capabilities(cx);
                    }
                    // 失败的扩展会保留旧进程与旧状态（引擎语义）—— 原话照登，不自己编。
                    Ok(Err(e)) => this.notify(format!("{e}"), NoticeKind::Error, cx),
                    Err(e) => this.notify(format!("任务挂了：{e}"), NoticeKind::Error, cx),
                }
                let _ = window;
                cx.notify();
            });
        })
        .detach();
    }

    /// 复制：把这条整目录复制成 `<名字>-copy`（`POST /v1/{kind}/duplicate`）。
    ///
    /// 三种仓共用一个动词、一个形状：技能 / 提示词走内核新加的 `duplicate_entry`，
    /// 扩展走 `/v1/extensions/duplicate`。不起名、不弹表单：复制是「照着这条再开一份」
    /// 的第一步，名字随时能改；多一层输入框只是把一次点击变成三次。重名由引擎挡住，原话照登。
    pub(crate) fn resource_duplicate(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(sel) = self.resources.selected.clone() else { return };
        let kind = sel.kind_of();
        let name = sel.name_of().to_string();
        // `format!("/v1/{}/duplicate")`：`{}` 展开成三个仓名，三个目标端点都在活路由表里。
        let gate_path = format!("/v1/{}/duplicate", kind.repo().key());
        if let Some(reason) = self.resource_write_gate("POST", &gate_path) {
            self.notify(reason, NoticeKind::Error, cx);
            return;
        }
        let Some(engine) = self.engine.clone() else {
            self.notify("还没连上引擎", NoticeKind::Error, cx);
            return;
        };
        let to = format!("{name}-copy");

        cx.spawn_in(window, async move |this, cx| {
            let Some(handle) = crate::TOKIO.get().cloned() else { return };
            let (key, n, target) = (kind.repo().key().to_string(), name.clone(), to.clone());
            let res = handle
                .spawn(async move {
                    engine
                        .resource_op(&key, "duplicate", &serde_json::json!({ "name": n, "to": target }))
                        .await
                })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                match res {
                    Ok(Ok(_)) => {
                        this.notify(format!("复制成 {to} —— 在仓库里，改完记得发布"), NoticeKind::Info, cx);
                        this.resources.selected = Some(match kind {
                            Kind::Skill => Selected::Skill(to.clone()),
                            Kind::Prompt => Selected::Prompt(to.clone()),
                            Kind::Ext => Selected::Ext(to.clone()),
                        });
                        this.load_resources(true, cx);
                    }
                    Ok(Err(e)) => this.notify(format!("{e}"), NoticeKind::Error, cx),
                    Err(e) => this.notify(format!("任务挂了：{e}"), NoticeKind::Error, cx),
                }
                let _ = window;
                cx.notify();
            });
        })
        .detach();
    }

    /// 归档 / 恢复 / 真删：先摆确认层，确认了才发请求。
    pub(crate) fn resource_ask_confirm(&mut self, act: ConfirmAct, cx: &mut Context<Self>) {
        let Some(sel) = self.resources.selected.clone() else { return };
        self.resources.confirm = Some(Confirm {
            kind: sel.kind_of(),
            name: sel.name_of().to_string(),
            entry: None,
            act,
            busy: false,
            err: None,
            batch_count: 0,
        });
        cx.notify();
    }

    /// 确认层的唯一出口（取消 / Esc / 出错后关掉都走这里）。
    ///
    /// 回滚的 plan 也在这一层收：确认层不在时 `plan` 留着就是一颗没人清的雷
    /// （下次打开确认层会拿到上一次那份）。这一处管，Esc 与「取消」不用各记一次。
    pub(crate) fn resource_confirm_no(&mut self, cx: &mut Context<Self>) {
        self.resources.confirm = None;
        self.resources.hist.plan = None;
        cx.notify();
    }

    pub(crate) fn resource_confirm_yes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Desk#68：批量三条走 `ext_batch` 的并发逐条（零新端点）。它们的闸门 / 结果面板
        // 都在那边，这里只做分派 —— 别把两套执行路径长在同一个函数里。
        if let Some(act) = self.resources.confirm.as_ref().map(|c| c.act)
            && self
                .resources
                .confirm
                .as_ref()
                .is_some_and(|c| c.is_batch())
        {
            self.ext_batch_run(act, window, cx);
            return;
        }
        // 回滚有自己那条路（带 hash + 草稿点名 + 460 宽确认层），**在闸门之前**就分派走：
        // 它要问的是 `/v1/repos/extend/rollback`，而下面那张 `gate_path` 是按
        // 「归档 / 变体 / 词表 / 垃圾站」排的。让它落进 `_ =>` 兜底就等于拿
        // `…/extend/archive` 的能力去判一条回滚 —— 同一扇门判两次、理由还会分叉（评审 E）。
        // 闸门只剩一处：`ext_history_rollback` 自己问 rollback 那条。
        if self.resources.confirm.as_ref().map(|c| c.act) == Some(ConfirmAct::Rollback) {
            self.ext_history_rollback(window, cx);
            return;
        }
        let kind = self.resources.confirm.as_ref().map(|c| c.kind);
        // 归档 / 恢复 / 真删是**仓级**动作（`/v1/repos/{repo}/{op}`），不是文件面的
        // `/v1/{kind}/{op}` —— 后者在引擎里根本不存在，以前点「归档」会静默 404。
        // 三条路径逐个写死（不拼模板）：台账扫描器要看见「客户端真会打的这一条」。
        // 变体三条走的是 `/v1/repos/extend/variants/*`（另一个前缀），闸门要按真实路径问，
        // 不然「能力没开」这件事会被一条不相干的模板挡掉或放行。
        let act_now = self.resources.confirm.as_ref().map(|c| c.act);
        let gate_path = match act_now {
            Some(ConfirmAct::PublishVariant) => "/v1/repos/extend/variants/publish",
            Some(ConfirmAct::Unbind) => "/v1/repos/extend/variants/unbind",
            Some(ConfirmAct::Prune) => "/v1/repos/extend/variants/prune",
            // 删类别：技能 / 提示词走 presets 那套（闸门问模板路径），扩展走自己那条。
            Some(ConfirmAct::CategoryRemove) => match kind {
                Some(Kind::Skill) | Some(Kind::Prompt) => "/v1/presets/{section}/categories",
                _ => "/v1/extensions/categories",
            },
            Some(ConfirmAct::TrashPurge) => "/v1/extensions/trash/purge",
            _ => match kind {
                Some(Kind::Skill) => "/v1/repos/skills/archive",
                Some(Kind::Prompt) => "/v1/repos/prompts/archive",
                _ => "/v1/repos/extend/archive",
            },
        };
        if let Some(reason) = self.resource_write_gate("POST", gate_path) {
            self.notify(reason, NoticeKind::Error, cx);
            return;
        }
        let Some(engine) = self.engine.clone() else { return };
        let Some(c) = self.resources.confirm.as_mut() else { return };
        let (kind, name, act, entry) = (c.kind, c.name.clone(), c.act, c.entry.clone());
        // 回滚在上面已经分派走了，到不了这里（`ConfirmAct::Rollback` 的闸门只在
        // `ext_history_rollback` 里问一次）。
        debug_assert!(act != ConfirmAct::Rollback);
        if act == ConfirmAct::DiscardEdit {
            self.resources.confirm = None;
            self.resources.edit = None;
            self.resources.view = View::Browse;
            cx.notify();
            return;
        }
        c.busy = true;
        c.err = None;
        cx.notify();

        cx.spawn_in(window, async move |this, cx| {
            let Some(handle) = crate::TOKIO.get().cloned() else { return };
            let op = match act {
                ConfirmAct::Archive => "archive",
                ConfirmAct::Restore => "restore",
                ConfirmAct::Purge => "purge",
                ConfirmAct::DiscardEdit | ConfirmAct::Rollback => unreachable!(),
                ConfirmAct::PublishVariant => "publish",
                ConfirmAct::Unbind => "unbind",
                ConfirmAct::Prune => "prune",
                // 这两条不走仓级 `repo_op`（各自的路径在下面按动作分派），
                // 这里给的只是给日志 / 闸门用的占位动词。
                ConfirmAct::CategoryRemove => "remove-category",
                ConfirmAct::TrashPurge => "purge-trash",
                // 批量三条在函数开头就分派走了，到不了这里。
                ConfirmAct::BatchArchive
                | ConfirmAct::BatchCategory
                | ConfirmAct::BatchRestore => unreachable!("批量走 ext_batch"),
            };
            // 变体只在扩展私库上（`extend`）；它的 body 用 `id`，仓级归档用 `name`。
            let variant_act = matches!(
                act,
                ConfirmAct::PublishVariant | ConfirmAct::Unbind | ConfirmAct::Prune
            );
            let repo = kind.repo().repo_key();
            let (n, body) = if variant_act {
                let body = match act {
                    ConfirmAct::PublishVariant => {
                        serde_json::json!({ "id": name, "message": format!("发布变体 {name}") })
                    }
                    ConfirmAct::Prune => serde_json::json!({ "id": name, "force": false }),
                    _ => serde_json::json!({ "id": name }),
                };
                (name.clone(), body)
            } else {
                (name.clone(), serde_json::json!({ "name": name }))
            };
            // 三个前缀各不相同（仓级 / 变体 / 词表 / 垃圾站），按动作分派而不是硬塞进
            // `repo_op` —— 把 `/v1/extensions/trash/purge` 塞进仓级模板就是再造一条假路径。
            let res = match act {
                ConfirmAct::CategoryRemove => {
                    let word = n.clone();
                    handle
                        .spawn(async move {
                            let repo = match kind {
                                Kind::Skill => "skills",
                                Kind::Prompt => "prompts",
                                Kind::Ext => "extend",
                            };
                            engine.repo_categories(repo, "remove", &word, None).await
                        })
                        .await
                }
                ConfirmAct::TrashPurge => {
                    let entry = entry.unwrap_or_default();
                    handle
                        .spawn(async move { engine.ext_trash_purge(&entry).await })
                        .await
                }
                _ if variant_act => {
                    handle
                        .spawn(async move { engine.variant_op("extend", op, &body).await })
                        .await
                }
                _ => {
                    handle
                        .spawn(async move { engine.repo_op(repo, op, &body).await })
                        .await
                }
            };

            let _ = this.update_in(cx, |this, window, cx| {
                let Some(c) = this.resources.confirm.as_mut() else { return };
                c.busy = false;
                match res {
                    Ok(Ok(_)) => {
                        let what = match act {
                            ConfirmAct::Archive => "归档了（搬进 .archive/ 并提交）",
                            ConfirmAct::Restore => "恢复回来了",
                            ConfirmAct::Purge => "真删了，归档区那份也没了",
                            ConfirmAct::PublishVariant => "变体分支推出去了",
                            ConfirmAct::Unbind => "解绑了（工作树还在，重新绑才回来）",
                            ConfirmAct::Prune => "清理了（工作树与分支都删了）",
                            ConfirmAct::CategoryRemove => "类别删了（挂着它的条目清成未分类）",
                            ConfirmAct::TrashPurge => "垃圾站那份真删了",
                            ConfirmAct::DiscardEdit | ConfirmAct::Rollback => unreachable!(),
                            ConfirmAct::BatchArchive
                            | ConfirmAct::BatchCategory
                            | ConfirmAct::BatchRestore => unreachable!("批量走 ext_batch"),
                        };
                        this.resources.confirm = None;
                        // 词表 / 垃圾站不是「选中某条扩展」的动作，别把选中清掉 ——
                        // 清掉就等于人刚看完的那一页跳空了。
                        if !matches!(act, ConfirmAct::CategoryRemove | ConfirmAct::TrashPurge) {
                            this.resources.selected = None;
                        }
                        this.load_resources(true, cx);
                        this.notify(format!("{n} {what}"), NoticeKind::Info, cx);
                        let _ = window;
                    }
                    Ok(Err(e)) => c.err = Some(format!("{e}")),
                    Err(e) => c.err = Some(format!("任务挂了：{e}")),
                }
                cx.notify();
            });
        })
        .detach();
    }
}

// ── 渲染 ───────────────────────────────────────────────────────────────

fn muted() -> u32 {
    t().p.muted
}
fn text_color() -> u32 {
    t().p.text
}

/// 变体表单：开变体（`bind`）或改分支（`branch`）。
///
/// 两个动作各只有一个输入框，但端点不同、必填项不同 —— 所以用一个视图 + `mode`，
/// 而不是两个几乎一样的表单。
pub(crate) fn render_variant(desk: &Desktop, cx: &mut Context<Desktop>) -> AnyElement {
    let Some(form) = desk.resources.variant.as_ref() else {
        return div().into_any_element();
    };
    let mode = form.mode;
    let busy = form.busy;
    let name = form.name.clone();
    let id = form.id.read(cx).value().to_string();
    // 「现在在哪条分支上」要读**绑定表里的那条**，不是输入框里的值 ——
    // 输入框默认被填成现有分支，两者长得一样，但人一改就分不清谁是谁了。
    let current = desk
        .resources
        .ext_view()
        .and_then(|v| v.variants)
        .and_then(|vs| {
            vs.family("extend")
                .find(|(vid, _)| *vid == &name)
                .map(|(_, b)| b.branch.clone())
        })
        .unwrap_or_default();

    let (title, sub, submit) = match mode {
        VariantMode::Bind => (
            format!("给 {name} 开变体"),
            "会把这条扩展的目录拷进一棵新的工作树，在自己的分支上改 —— 主干不动。",
            "开变体",
        ),
        VariantMode::Branch => (
            format!("{name} 换分支"),
            "工作树会切到新分支。主干（main / master / HEAD）不许当变体分支。",
            "换分支",
        ),
    };

    let mut left = div()
        .flex()
        .flex_col()
        .w_full()
        .gap(t().d(15.))
        .px(t().d(22.))
        .py(t().d(18.));

    if mode == VariantMode::Bind {
        left = left.child(field(
            "变体 id",
            true,
            "绑定表里这一条的名字，也是分支名 `variant/extension/<id>` 的后半段。\n             默认 `<名字>-copy`；撞了引擎会原话拒绝。",
            div()
                .w_full()
                .h(t().d(31.))
                .child(Input::new(&form.id).appearance(true))
                .into_any_element(),
        ));
    } else {
        left = left.child(field(
            "新分支名",
            true,
            "变体分支由引擎建（`variant/extension/<id>`）；这里填**要切过去的那个分支**。\n             填错只会失败，不会动主干。",
            div()
                .w_full()
                .h(t().d(31.))
                .child(Input::new(&form.branch).appearance(true))
                .into_any_element(),
        ));
    }

    if mode == VariantMode::Branch {
        left = left.child(field(
            "现在在哪条分支上",
            false,
            "只作对照，改不了这一格。",
            div()
                .w_full()
                .px(t().d(10.))
                .py(t().d(7.))
                .rounded(t().r(6.))
                .bg(rgb(t().p.surface))
                .font_family("JetBrainsMono")
                .text_size(t().fs(11.5))
                .text_color(rgb(t().p.text_2))
                .child(if current.is_empty() { "—（绑定表里没有这一条）".to_string() } else { current.clone() })
                .into_any_element(),
        ));
    }

    if let Some(err) = form.err.as_ref() {
        left = left.child(
            div()
                .px(t().d(10.))
                .py(t().d(8.))
                .rounded(t().r(6.))
                .bg(rgb(t().p.danger_soft))
                .text_size(t().fs(11.5))
                .line_height(t().d(17.))
                .text_color(rgb(t().p.danger_fg))
                .child(err.clone()),
        );
    }

    let foot = div()
        .flex()
        .items_center()
        .gap(t().d(10.))
        .px(t().d(22.))
        .py(t().d(11.))
        .border_t(t().d(1.))
        .border_color(rgb(t().p.line_soft))
        .child(
            div()
                .flex_1()
                .text_size(t().fs(11.5))
                .text_color(rgb(muted()))
                .child(if busy { "正在问引擎…".to_string() } else { id.clone() }),
        )
        .child(ghost_btn("res-var-cancel", "取消").on_click(cx.listener(
            |this, _: &ClickEvent, _, cx| {
                this.resource_cancel_variant(cx);
            },
        )))
        .child(btn("res-var-submit", submit, true).on_click(cx.listener(
            |this, _: &ClickEvent, window, cx| {
                this.resource_submit_variant(window, cx);
            },
        )));

    div()
        .flex()
        .flex_col()
        .flex_1()
        .h_full()
        .min_w(t().d(0.))
        .bg(rgb(t().p.panel))
        .child(page_head(&title, &sub))
        .child(
            div()
                .id("res-var-body")
                .flex()
                .flex_col()
                .flex_1()
                .min_h(t().d(0.))
                .overflow_y_scroll()
                .child(left),
        )
        .child(foot)
        .into_any_element()
}

/// 改类别：一个输入框 + 一句「空着就是清空」。
pub(crate) fn render_category(desk: &Desktop, cx: &mut Context<Desktop>) -> AnyElement {
    let Some(form) = desk.resources.category.as_ref() else {
        return div().into_any_element();
    };
    let busy = form.busy;
    let name = form.name.clone();
    let value = form.input.read(cx).value().to_string();

    let mut left = div()
        .flex()
        .flex_col()
        .w_full()
        .gap(t().d(15.))
        .px(t().d(22.))
        .py(t().d(18.))
        .child(field(
            "类别",
            false,
            "写进 nous.json 的 category。空着提交 = 清空类别（不是「不改」）。\n             父类别不存在时引擎会自己补进词表；类别树那一栏读的就是这份词表。",
            div()
                .w_full()
                .h(t().d(31.))
                .child(Input::new(&form.input).appearance(true))
                .into_any_element(),
        ));

    if let Some(err) = form.err.as_ref() {
        left = left.child(
            div()
                .px(t().d(10.))
                .py(t().d(8.))
                .rounded(t().r(6.))
                .bg(rgb(t().p.danger_soft))
                .text_size(t().fs(11.5))
                .line_height(t().d(17.))
                .text_color(rgb(t().p.danger_fg))
                .child(err.clone()),
        );
    }

    let foot = div()
        .flex()
        .items_center()
        .gap(t().d(10.))
        .px(t().d(22.))
        .py(t().d(11.))
        .border_t(t().d(1.))
        .border_color(rgb(t().p.line_soft))
        .child(
            div()
                .flex_1()
                .text_size(t().fs(11.5))
                .text_color(rgb(muted()))
                .child(if busy {
                    "正在问引擎…".to_string()
                } else if value.trim().is_empty() {
                    format!("{name}：清空类别")
                } else {
                    format!("{name} → {}", value.trim())
                }),
        )
        .child(ghost_btn("res-cat-cancel", "取消").on_click(cx.listener(
            |this, _: &ClickEvent, _, cx| {
                this.resource_cancel_category(cx);
            },
        )))
        .child(btn("res-cat-submit", "改类别", true).on_click(cx.listener(
            |this, _: &ClickEvent, window, cx| {
                this.resource_submit_category(window, cx);
            },
        )));

    div()
        .flex()
        .flex_col()
        .flex_1()
        .h_full()
        .min_w(t().d(0.))
        .bg(rgb(t().p.panel))
        .child(page_head(
            &format!("{name} 的类别"),
            "类别是给人分组的，不影响装载；空的类别照样跑。",
        ))
        .child(
            div()
                .id("res-cat-body")
                .flex()
                .flex_col()
                .flex_1()
                .min_h(t().d(0.))
                .overflow_y_scroll()
                .child(left),
        )
        .child(foot)
        .into_any_element()
}

/// 垃圾站：卸载过、还没真删的源码目录。
///
/// 这一页存在的理由：卸载只是把目录 `rename` 进 `data/extend-trash/`。看不见它，
/// 「卸载」和「扔掉」在界面上就是同一个按钮。
pub(crate) fn render_trash(desk: &Desktop, cx: &mut Context<Desktop>) -> AnyElement {
    let items = desk
        .resources
        .ext_trash
        .as_ref()
        .map(|t| t.items.clone())
        .unwrap_or_default();

    let n_items = items.len();
    let mut body = div().flex().flex_col().w_full();
    if items.is_empty() {
        body = body.child(
            div()
                .py(t().d(16.))
                .text_size(t().fs(11.5))
                .text_color(rgb(muted()))
                .child("垃圾站是空的。卸载过的扩展会先落到这里，装回来最快就是从这儿拿。"),
        );
    }
    // Desk#68：垃圾站也有选择模式（「从垃圾站恢复」）。选择态的行是另一套 ——
    // 点一下只勾选，不给「装回来 / 彻底删除」那两颗按钮（批量条只管恢复）。
    let batch_mode = desk.resources.batch.mode;
    for item in items {
        let name = item.name.clone();
        let entry = item.entry.clone();
        let install_name = name.clone();
        let purge_name = name.clone();
        // 一行一个 id：卸载过两份同名扩展时，两颗「装回来」不能共用一个 ElementId。
        let id_install = format!("res-trash-install-{entry}");
        let id_purge = format!("res-trash-purge-{entry}");
        if batch_mode {
            let stamp = stamp_label(item.trashed_at);
            body = body.child(crate::ext_batch::trash_row(&name, &entry, &stamp, desk, cx));
            continue;
        }
        body = body.child(
            div()
                .flex()
                .items_center()
                .gap(t().d(10.))
                .px(t().d(10.))
                .py(t().d(8.))
                .rounded(t().r(6.))
                .hover(|el| el.bg(rgb(t().p.hover)))
                .child(
                    div()
                        .flex_1()
                        .flex()
                        .flex_col()
                        .gap(t().d(2.))
                        .child(
                            div()
                                .text_size(t().fs(12.5))
                                .text_color(rgb(text_color()))
                                .child(name.clone()),
                        )
                        .child(
                            div()
                                .font_family("JetBrainsMono")
                                .text_size(t().fs(10.5))
                                .text_color(rgb(muted()))
                                .child(format!(
                                    "{} · {}{}",
                                    item.entry,
                                    stamp_label(item.trashed_at),
                                    if item.has_manifest { "" } else { " · 清单没了" }
                                )),
                        ),
                )
                .child(btn(&id_install, "装回来", true).on_click(cx.listener(
                    move |this, _: &ClickEvent, window, cx| {
                        this.resource_trash_install(install_name.clone(), window, cx);
                    },
                )))
                .child(
                    ghost_btn(&id_purge, "彻底删除")
                        .text_color(rgb(t().p.danger_fg))
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.resource_trash_ask_purge(purge_name.clone(), entry.clone(), cx);
                        })),
                ),
        );
    }

    let foot = div()
        .flex()
        .items_center()
        .gap(t().d(10.))
        .px(t().d(22.))
        .py(t().d(11.))
        .border_t(t().d(1.))
        .border_color(rgb(t().p.line_soft))
        .child(
            div()
                .flex_1()
                .text_size(t().fs(11.5))
                .text_color(rgb(muted()))
                .child(format!("{n_items} 份 · 装回来优先拿最近那份")),
        )
        .child(ghost_btn("res-trash-back", "返回").on_click(cx.listener(
            |this, _: &ClickEvent, _, cx| this.resource_close_trash(cx),
        )));

    div()
        .flex()
        .flex_col()
        .flex_1()
        .h_full()
        .min_w(t().d(0.))
        .bg(rgb(t().p.panel))
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(page_head(
                    "垃圾站",
                    "卸载只是把源码目录搬进 data/extend-trash/ —— 这里是那些目录，装回来最快，彻底删除不可逆。",
                ))
                .child(
                    div()
                        .pr(t().d(22.))
                        .child(crate::ext_batch::select_button(desk, cx)),
                ),
        )
        .child(
            div()
                .id("res-trash-body")
                .flex()
                .flex_col()
                .flex_1()
                .min_h(t().d(0.))
                .overflow_y_scroll()
                .px(t().d(22.))
                .py(t().d(18.))
                .child(body),
        )
        .when(batch_mode, |el| {
            el.child(crate::ext_batch::bottom_bar(desk, true, cx))
        })
        .child(foot)
        .into_any_element()
}

/// 卸载时间的口径：只说「多久以前」，没人需要毫秒。
pub(crate) fn stamp_label(ms: u64) -> String {
    if ms == 0 {
        return "时间不详".into();
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(ms);
    let mins = now.saturating_sub(ms) / 60_000;
    match mins {
        0 => "刚刚".into(),
        m if m < 60 => format!("{m} 分钟前"),
        m if m < 60 * 24 => format!("{} 小时前", m / 60),
        m => format!("{} 天前", m / (60 * 24)),
    }
}

fn btn(id: &str, label: &str, primary: bool) -> Stateful<Div> {
    div()
        .id(ElementId::Name(id.into()))
        .flex()
        .items_center()
        .justify_center()
        .h(t().d(28.))
        .px(t().d(12.))
        .rounded(t().r(7.))
        .text_size(t().fs(11.5))
        .bg(rgb(if primary { t().p.accent } else { t().p.hover }))
        .text_color(rgb(if primary { t().p.on_accent } else { t().p.text_2 }))
        .hover(|el| el.bg(rgb(if primary { t().p.accent_hover } else { t().p.line })))
        .child(label.to_string())
}

fn ghost_btn(id: &str, label: &str) -> Stateful<Div> {
    div()
        .id(ElementId::Name(id.into()))
        .flex()
        .items_center()
        .justify_center()
        .h(t().d(28.))
        .px(t().d(10.))
        .rounded(t().r(7.))
        .border(t().d(1.))
        .border_color(rgb(t().p.line))
        .text_size(t().fs(11.5))
        .text_color(rgb(t().p.text_2))
        .hover(|el| el.bg(rgb(t().p.hover)))
        .child(label.to_string())
}

fn code_block(text: &str) -> AnyElement {
    div()
        .p(t().d(10.))
        .rounded(t().r(7.))
        .bg(rgb(t().p.code_bg))
        .border(t().d(1.))
        .border_color(rgb(t().p.line_soft))
        .text_size(t().fs(11.))
        .line_height(t().d(17.))
        .font_family("JetBrainsMono")
        .text_color(rgb(t().p.text_2))
        .child(text.to_string())
        .into_any_element()
}

fn page_head(title: &str, sub: &str) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(t().d(3.))
        .px(t().d(22.))
        .py(t().d(14.))
        .border_b(t().d(1.))
        .border_color(rgb(t().p.line_soft))
        .child(
            div()
                .text_size(t().fs(15.))
                .text_color(rgb(text_color()))
                .child(title.to_string()),
        )
        .child(
            div()
                .text_size(t().fs(11.5))
                .text_color(rgb(muted()))
                .child(sub.to_string()),
        )
}

fn field(label: &str, req: bool, hint: &str, input: AnyElement) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .w_full()
        .gap(t().d(5.))
        .child(
            div()
                .flex()
                .gap(t().d(2.))
                .text_size(t().fs(11.5))
                .text_color(rgb(t().p.text_2))
                .child(label.to_string())
                .when(req, |el| {
                    el.child(
                        div()
                            .text_size(t().fs(11.5))
                            .text_color(rgb(t().p.danger))
                            .child("*"),
                    )
                }),
        )
        .when(!hint.is_empty(), |el| {
            el.child(
                div()
                    .text_size(t().fs(11.))
                    .text_color(rgb(t().p.faint))
                    .line_height(t().d(16.))
                    .child(hint.to_string()),
            )
        })
        .child(input)
        .into_any_element()
}

/// 新建：左边表单、右边落盘预览。改一个字右边跟着变（订阅在 `resource_new` 里）。
pub(crate) fn render_new(desk: &Desktop, cx: &mut Context<Desktop>) -> AnyElement {
    let Some(form) = desk.resources.form.as_ref() else {
        return div().into_any_element();
    };
    let kind = form.kind;
    let busy = form.busy;
    let name = form.name.read(cx).value().to_string();
    let text = form.text.read(cx).value().to_string();
    let body = form.body.read(cx).value().to_string();
    let category = form.category.read(cx).value().to_string();
    let root = repo_root(desk, kind.repo());

    let files = landing_files(kind, &name, &text, &category, &body, &root);

    let (text_label, text_hint) = match kind {
        Kind::Skill => ("description", "模型靠这一行判断该不该用这条技能 —— 引擎会拒空的。写进 SKILL.md 的 frontmatter。"),
        Kind::Prompt => ("summary", "人靠这一行决定选不选它 —— 写进 nous.json。正文进编辑器里写。"),
        Kind::Ext => ("一句话说明", "卡片上就靠它认人 —— 必填，≤ 200 字。写进 nous.json 的 summary。"),
    };
    let name_hint = match kind {
        Kind::Ext => "小写字母 / 数字 / 连字符，建完就是目录名。核心三条（nous / skills / prompts）不让用。",
        _ => "正则 ^[a-z0-9][a-z0-9._-]*$，≤ 64 字。名字就是目录名，新建那一刻定型。",
    };

    let mut left = div()
        .flex()
        .flex_col()
        .w_full()
        .gap(t().d(15.))
        .px(t().d(22.))
        .py(t().d(18.))
        .child(field(
            "名字",
            true,
            name_hint,
            div()
                .w_full()
                .h(t().d(31.))
                .child(Input::new(&form.name).appearance(true))
                .into_any_element(),
        ))
        .child(field(
            text_label,
            true,
            text_hint,
            div()
                .w_full()
                .h(t().d(70.))
                .child(Input::new(&form.text).appearance(true))
                .into_any_element(),
        ));

    if kind == Kind::Prompt {
        left = left.child(field(
            "正文（可空）",
            false,
            "空着就落一个 # 名字 的标题 —— 标题也会进提示词。",
            div()
                .w_full()
                .h(t().d(70.))
                .child(Input::new(&form.body).appearance(true))
                .into_any_element(),
        ));
    }
    left = left.child(field(
        "类别（只写一个，可空）",
        false,
        "类别就是目录：`写作/长文` 会落进 `Skill/写作/长文/<名字>`，空 = 未分类（放在仓根）。",
        div()
            .w_full()
            .h(t().d(31.))
            .child(Input::new(&form.category).appearance(true))
            .into_any_element(),
    ));

    if let Some(err) = form.err.as_ref() {
        left = left.child(
            div()
                .px(t().d(10.))
                .py(t().d(8.))
                .rounded(t().r(6.))
                .bg(rgb(t().p.danger_soft))
                .text_size(t().fs(11.5))
                .line_height(t().d(17.))
                .text_color(rgb(t().p.danger_fg))
                .child(err.clone()),
        );
    }

    let mut right = div()
        .flex()
        .flex_col()
        .gap(t().d(10.))
        .id("res-new-preview")
        .w(t().d(400.))
        .flex_shrink_0()
        .min_h(t().d(0.))
        .overflow_y_scroll()
        .border_l(t().d(1.))
        .border_color(rgb(t().p.line_soft))
        .bg(rgb(t().p.panel_alt))
        .px(t().d(18.))
        .py(t().d(18.))
        .child(
            div()
                .text_size(t().fs(11.))
                .text_color(rgb(muted()))
                .child("落盘预览（改一个字这里就跟着变）"),
        );
    for (path, content) in &files {
        right = right
            .child(
                div()
                    .pt(t().d(4.))
                    .text_size(t().fs(10.5))
                    .font_family("JetBrainsMono")
                    .text_color(rgb(t().p.link))
                    .child(path.clone()),
            )
            .child(code_block(content));
    }

    let foot = div()
        .flex()
        .items_center()
        .gap(t().d(10.))
        .px(t().d(22.))
        .py(t().d(11.))
        .border_t(t().d(1.))
        .border_color(rgb(t().p.line_soft))
        .child(
            div()
                .flex_1()
                .text_size(t().fs(11.5))
                .text_color(rgb(muted()))
                .child(if busy {
                    "正在建…".to_string()
                } else {
                    "建完停在「未发布」，不自动发布".to_string()
                }),
        )
        .child(
            ghost_btn("res-new-cancel", "取消").on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.resource_cancel_new(cx);
            })),
        )
        .child(
            btn(
                "res-new-submit",
                if kind == Kind::Prompt { "建，去编辑正文" } else { "建，去编辑" },
                true,
            )
            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                this.resource_submit_new(window, cx);
            })),
        );

    div()
        .flex()
        .flex_col()
        .flex_1()
        .h_full()
        .min_w(t().d(0.))
        .bg(rgb(t().p.panel))
        .child(page_head(
            &format!("新建{}", kind.label()),
            "必填项三张表各不相同；右边是马上要落盘的内容，边填边看。",
        ))
        .child(
            div()
                .flex()
                .flex_row()
                .flex_1()
                .min_h(t().d(0.))
                .child(
                    div()
                        .id("res-new-form")
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w(t().d(0.))
                        .min_h(t().d(0.))
                        .overflow_y_scroll()
                        .child(left),
                )
                .child(right),
        )
        .child(foot)
        .into_any_element()
}

/// 编辑：整页工作台（文件树 + 正文 + 状态），不是盖在列表上的右栏抽屉。
pub(crate) fn render_edit(desk: &Desktop, cx: &mut Context<Desktop>) -> AnyElement {
    let Some(e) = desk.resources.edit.as_ref() else {
        return div().into_any_element();
    };
    let current = e.editor.read(cx).value().to_string();
    let dirty = e.dirty(&current);
    let lines = current.lines().count();
    let added = lines as i64 - e.saved.lines().count() as i64;

    let mut tree = div()
        .flex()
        .flex_col()
        .gap(t().d(1.))
        .w(t().d(200.))
        .flex_shrink_0()
        .bg(rgb(t().p.list_bg))
        .border_r(t().d(1.))
        .border_color(rgb(t().p.line))
        .p(t().d(8.));
    if e.files.is_empty() {
        tree = tree.child(
            div()
                .p(t().d(8.))
                .text_size(t().fs(11.))
                .text_color(rgb(muted()))
                .child(if e.loading { "拉文件…" } else { "这个目录里没有文件" }),
        );
    }
    for f in &e.files {
        let on = f.path == e.active;
        let path = f.path.clone();
        tree = tree.child(
            div()
                .id(ElementId::Name(format!("res-file-{path}").into()))
                .flex()
                .items_center()
                .gap(t().d(6.))
                .px(t().d(8.))
                .py(t().d(5.))
                .rounded(t().r(6.))
                .text_size(t().fs(11.5))
                .bg(rgb(if on { t().p.accent_soft } else { t().p.list_bg }))
                .text_color(rgb(if on { t().p.accent_fg } else { t().p.text_2 }))
                .hover(|el| el.bg(rgb(t().p.hover)))
                .child(
                    div()
                        .flex_1()
                        .min_w(t().d(0.))
                        .truncate()
                        .child(f.path.clone()),
                )
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    this.resource_pick_file(path.clone(), window, cx);
                })),
        );
    }

    let status = div()
        .flex()
        .flex_col()
        .gap(t().d(12.))
        .w(t().d(230.))
        .flex_shrink_0()
        .border_l(t().d(1.))
        .border_color(rgb(t().p.line_soft))
        .px(t().d(15.))
        .py(t().d(14.))
        .child(
            div()
                .text_size(t().fs(10.5))
                .text_color(rgb(muted()))
                .child("状态"),
        )
        .child(kv("装载", if e.loading { "拉文件…" } else { "正常" }))
        .child(kv("改动", &format!("{}{} 行", if added >= 0 { "+" } else { "" }, added)))
        .child(kv("并发闸", if e.etag.is_empty() { "—" } else { "已拿到 etag" }))
        .child(kv("仓库", &format!("{}/{}/", repo_root(desk, e.kind.repo()), e.name)))
        .child(
            div()
                .px(t().d(10.))
                .py(t().d(8.))
                .rounded(t().r(6.))
                .bg(rgb(t().p.hover))
                .text_size(t().fs(11.))
                .line_height(t().d(16.))
                .text_color(rgb(muted()))
                .child("存草稿只落盘、不提交。要进别人的视野得去「发布」。"),
        )
        .when_some(e.err.clone(), |el, err| {
            el.child(
                div()
                    .px(t().d(10.))
                    .py(t().d(8.))
                    .rounded(t().r(6.))
                    .bg(rgb(t().p.danger_soft))
                    .text_size(t().fs(11.))
                    .line_height(t().d(16.))
                    .text_color(rgb(t().p.danger_fg))
                    .child(err),
            )
        });

    let foot = div()
        .flex()
        .items_center()
        .gap(t().d(10.))
        .px(t().d(22.))
        .py(t().d(11.))
        .border_t(t().d(1.))
        .border_color(rgb(t().p.line_soft))
        .child(
            div()
                .flex_1()
                .text_size(t().fs(11.5))
                .text_color(rgb(muted()))
                .child(if dirty {
                    "有没存的改动（关掉会问一句）".to_string()
                } else {
                    "没有改动".to_string()
                }),
        )
        .child(
            ghost_btn("res-edit-close", "关掉").on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.resource_close_edit(cx);
            })),
        )
        .child(
            btn("res-edit-save", if e.busy { "存…" } else { "保存" }, true).on_click(
                cx.listener(|this, _: &ClickEvent, window, cx| {
                    this.resource_save(window, cx);
                }),
            ),
        );

    div()
        .flex()
        .flex_col()
        .flex_1()
        .h_full()
        .min_w(t().d(0.))
        .bg(rgb(t().p.panel))
        .child(page_head(
            &format!("{} · {}", e.name, e.kind.label()),
            "整页工作台：左边文件树、中间正文、右边状态。不是盖在列表上的右栏抽屉。",
        ))
        .child(
            div()
                .flex()
                .flex_row()
                .flex_1()
                .min_h(t().d(0.))
                .child(tree)
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w(t().d(0.))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(t().d(8.))
                                .px(t().d(16.))
                                .py(t().d(8.))
                                .border_b(t().d(1.))
                                .border_color(rgb(t().p.line_soft))
                                .child(
                                    div()
                                        .text_size(t().fs(11.))
                                        .font_family("JetBrainsMono")
                                        .text_color(rgb(muted()))
                                        .child(e.active.clone()),
                                ),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_h(t().d(0.))
                                .p(t().d(10.))
                                .child(Textarea::new(&e.editor).h_full()),
                        ),
                )
                .child(status),
        )
        .child(foot)
        .into_any_element()
}

fn kv(k: &str, v: &str) -> AnyElement {
    div()
        .flex()
        .gap(t().d(6.))
        .text_size(t().fs(11.5))
        .child(div().w(t().d(46.)).text_color(rgb(muted())).child(k.to_string()))
        .child(
            div()
                .flex_1()
                .min_w(t().d(0.))
                .text_color(rgb(text_color()))
                .child(v.to_string()),
        )
        .into_any_element()
}

// ── 发布 ───────────────────────────────────────────────────────────────

/// 一个单元的文件级增删是从 `pending/diff` 的全文中算出来的：引擎只给改动前 / 后正文，
/// 行级 diff 在客户端（同一份 `diff::diff_lines`，编辑器也在用）。
///
/// 回包形状与 `pending` 的 `paths[]` 同一口径：`path` 是仓根相对，`before` / `after`
/// 是全文。新增文件 `before` 为空、删除文件 `after` 为空。
pub(crate) fn diff_counts(before: &str, after: &str) -> (usize, usize) {
    let mut add = 0;
    let mut del = 0;
    for line in nous_engine::diff::diff_lines(before, after) {
        match line.kind {
            nous_engine::diff::DiffKind::Add => add += 1,
            nous_engine::diff::DiffKind::Del => del += 1,
            nous_engine::diff::DiffKind::Same => {}
        }
    }
    (add, del)
}

/// 文件状态字母：盘上没有 = 新增（A），HEAD 里没有 = 新增（A），两边都有 = 改（M），
/// 后正文为空 = 删（D）。跟 `git status --porcelain` 的读法一致，不自己另编一套。
pub(crate) fn file_state(before: &str, after: &str) -> &'static str {
    if after.is_empty() {
        "D"
    } else if before.is_empty() {
        "A"
    } else {
        "M"
    }
}

/// 一个仓的默认提交说明。与内核 `POST /v1/{kind}/publish` 里那句一致 ——
/// 抽屉的说明框空着时就用它，不让「空说明」变成一条无题的提交。
pub(crate) fn default_message(repo: Repo) -> &'static str {
    match repo {
        Repo::Skills => "skill: 更新技能仓库",
        Repo::Prompts => "prompt: 更新模板仓库",
        Repo::Extensions => "extend: 更新扩展仓库",
    }
}

/// 这条单元里**能进提交**的路径。
///
/// `unpushed` 单元的 `paths[]` 是**历史提交里**的路径，工作区与 index 早已没有它们
/// （改名 / 删过）。把它们发去 `POST /v1/repos/{repo}/commit` 就是内核那条
/// `fatal: pathspec ... did not match any file(s)`（2026-12-10 真机 500）。
/// 内核现在也会自己过滤一遍（`changed_paths`），这里是第二道 —— 少发一条没意义的路径。
pub(crate) fn unit_commit_paths(unit: &RepoPendingUnit) -> Vec<String> {
    if unit.state == "unpushed" {
        Vec::new()
    } else {
        unit.paths.clone()
    }
}

/// 发布类请求的静默重试：网络层失败（`EngineError::Http`）/ 5xx / 429 时用**同一个锚**
/// 再发几次，退避 0.5s → 1s → 2s（与发消息同一套判据，见 `crate::retry`）。
///
/// 为什么发布也要：Desk 挂机一阵之后，连接池里那条 keep-alive 早被内核关掉了，
/// 第一次点发布就撞上 —— reqwest **不会**自己重发，用户看到的是
/// `网络：error sending request for url (…/v1/skills/publish)`（2026-12-10 真机截图）。
///
/// 重试安全：`commit` 带 `request_id`（同锚重放回第一次的回执）；`publish` 在
/// 「没有 dirty 路径」时只推（`publish_entry`），重放不会落第二条提交。
async fn publish_retry<T, Fut, F>(mut once: F) -> Result<T, nous_engine::EngineError>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<T, nous_engine::EngineError>>,
{
    let mut attempts_done = 0u32;
    loop {
        match once().await {
            Err(err) if crate::retry::should_retry(&err, attempts_done) => {
                if let Some(delay) = crate::retry::backoff(attempts_done) {
                    tokio::time::sleep(delay).await;
                }
                attempts_done += 1;
            }
            other => return other,
        }
    }
}

/// 这个仓的待发布单元（仓片抽屉的清单）。仓片探针与抽屉读的是同一份缓存。
pub(crate) fn repo_units(desk: &Desktop, repo: Repo) -> Vec<RepoPendingUnit> {
    let idx = crate::resources::Section::slot_of(repo);
    desk.resources.probe[idx]
        .pending
        .as_ref()
        .map(|p| p.units.clone())
        .unwrap_or_default()
}

impl Desktop {
    /// 打开 / 收起仓片抽屉。打开时默认看当前段那个仓，并把那个仓的待发布清单拉一次。
    pub(crate) fn resource_publish_open(&mut self, open: bool, window: &mut Window, cx: &mut Context<Self>) {
        if !open {
            self.resources.publish.open = false;
            self.resources.publish.unit = None;
            cx.notify();
            return;
        }
        self.resources.publish.open = true;
        self.resources.publish.tab = self.resources.section.repo();
        self.resources.publish.unit = None;
        if self.resources.publish.batch_message.is_none() {
            let input = cx.new(|cx| InputState::new(window, cx).placeholder("提交说明（可空）"));
            // 抽屉那层永远是展开的（没有「盖住正文」这回事），所以只订阅改字重画，
            // 不给它绑回车 —— 回车在这里没有可确认的东西。
            let sub = cx.subscribe_in(&input, window, |_, _, ev: &InputEvent, _, cx| {
                if matches!(ev, InputEvent::Change) {
                    cx.notify();
                }
            });
            self.resources.write_subs.push(sub);
            self.resources.publish.batch_message = Some(input);
        }
        self.ensure_repo_probe(false, cx);
        cx.notify();
    }

    /// 收起仓片抽屉（不需要 `window`：输入框留着，下次打开还是那段说明）。
    pub(crate) fn close_publish_drawer(&mut self, cx: &mut Context<Self>) {
        self.resources.publish.open = false;
        self.resources.publish.unit = None;
        cx.notify();
    }

    /// 抽屉里换仓：清单是各仓自己的探针缓存，换过去没拉过就拉一次。
    pub(crate) fn resource_publish_tab(&mut self, repo: Repo, cx: &mut Context<Self>) {
        self.resources.publish.tab = repo;
        self.resources.publish.unit = None;
        // 抽屉里的仓就是当前段那个：探针按段槽位存，段不跟着换，就会拉一个仓的清单、
        // 画另一个仓的（两份真相）。`resource_section` 自己会拉清单。
        let section = crate::resources::Section::from_repo(repo);
        if self.resources.section != section {
            self.resource_section(section, cx);
        }
        cx.notify();
    }

    /// 勾 / 取消一个待发布单元。
    pub(crate) fn resource_publish_toggle(&mut self, repo: Repo, name: &str, cx: &mut Context<Self>) {
        self.resources.publish.toggle(repo, name);
        cx.notify();
    }

    /// 全选 / 全不选这一仓（只动还在清单里的）。
    pub(crate) fn resource_publish_toggle_all(&mut self, repo: Repo, cx: &mut Context<Self>) {
        let units = repo_units(self, repo);
        let all_picked = units.iter().all(|u| self.resources.publish.is_picked(repo, &u.name));
        for u in &units {
            let picked = self.resources.publish.is_picked(repo, &u.name);
            if all_picked == picked {
                self.resources.publish.toggle(repo, &u.name);
            }
        }
        cx.notify();
    }

    /// 在详情列展开一条单元（文件级增删按需拉一次 `pending/diff`）。
    pub(crate) fn resource_publish_unit(&mut self, repo: Repo, name: String, cx: &mut Context<Self>) {
        let key = (repo, name.clone());
        let already = self.resources.publish.unit.as_ref() == Some(&key);
        self.resources.publish.unit = if already { None } else { Some(key.clone()) };
        cx.notify();
        if already || self.resources.publish.unit_diff.contains_key(&key) {
            return;
        }
        let Some(engine) = self.engine.clone() else { return };
        let paths = repo_units(self, repo)
            .into_iter()
            .find(|u| u.name == name)
            .map(|u| u.paths)
            .unwrap_or_default();
        self.resources.publish.unit_diff.insert(
            key.clone(),
            UnitDiff { lines: Vec::new(), loading: true, err: None },
        );
        cx.spawn(async move |this, cx| {
            let Some(handle) = crate::TOKIO.get().cloned() else { return };
            let repo_key = repo.repo_key().to_string();
            let res = handle
                .spawn(async move {
                    let mut out = Vec::new();
                    for path in paths {
                        let v = engine.pending_diff(&repo_key, &path).await?;
                        let before = v.get("before").and_then(|x| x.as_str()).unwrap_or_default();
                        let after = v.get("after").and_then(|x| x.as_str()).unwrap_or_default();
                        let (a, d) = diff_counts(before, after);
                        out.push((path, a, d, file_state(before, after)));
                    }
                    Ok::<_, nous_engine::EngineError>(out)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                // 发布已经清掉了这一条（缓存里没有了）：旧回话别再插回去。
                if this.resources.publish.unit_diff.get(&key).is_none() {
                    return;
                }
                let (lines, err) = match res {
                    Ok(Ok(rows)) => (
                        rows.into_iter().map(|(p, a, d, st)| (p, st, a, d)).collect(),
                        None,
                    ),
                    Ok(Err(e)) => (Vec::new(), Some(format!("{e}"))),
                    Err(e) => (Vec::new(), Some(format!("任务挂了：{e}"))),
                };
                this.resources.publish.unit_diff.insert(
                    key,
                    UnitDiff { lines, loading: false, err },
                );
                cx.notify();
            });
        })
        .detach();
    }

    /// 单条发布：只提交这一条的路径（`POST /v1/repos/{repo}/commit`，与抽屉同一条端点）。
    ///
    /// **不走 `POST /v1/{kind}/publish`**：那个端点把仓里所有 dirty 路径一起提交，
    /// 「只发这一条」就成了一句空话。`publish` 仍是整仓一发（历史页的回滚横幅走它）。
    pub(crate) fn resource_publish_one(
        &mut self,
        repo: Repo,
        name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(reason) =
            self.resource_write_gate("POST", &format!("/v1/repos/{}/commit", repo.repo_key()))
        {
            self.notify(reason, NoticeKind::Error, cx);
            return;
        }
        let Some(engine) = self.engine.clone() else {
            self.notify("还没连上引擎", NoticeKind::Error, cx);
            return;
        };
        let unit = repo_units(self, repo).into_iter().find(|u| u.name == name);
        let Some(unit) = unit else {
            self.notify(format!("{name} 没有待发布的改动"), NoticeKind::Info, cx);
            return;
        };
        // 没有路径 = 只有「已提交没推」：没有要提交的，只剩推（同抽屉那条路）。
        let only_push = unit_commit_paths(&unit).is_empty();
        let message = self
            .resources
            .publish
            .message
            .as_ref()
            .map(|i| i.read(cx).value().trim().to_string())
            .filter(|m| !m.is_empty())
            .unwrap_or_else(|| default_message(repo).to_string());
        let request_id = format!(
            "desk-{}-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos(),
            std::process::id()
        );
        let paths = unit_commit_paths(&unit);
        let i = PublishState::idx(repo);
        self.resources.publish.busy[i] = true;
        self.resources.publish.err[i] = None;
        cx.notify();

        cx.spawn_in(window, async move |this, cx| {
            let Some(handle) = crate::TOKIO.get().cloned() else { return };
            let repo_key = repo.repo_key().to_string();
            let sent = paths.clone();
            let res = handle
                .spawn(async move {
                    // 同上：网络层失败静默重发（同一锚）。
                    publish_retry(|| {
                        let engine = engine.clone();
                        let repo_key = repo_key.clone();
                        let sent = sent.clone();
                        let message = message.clone();
                        let request_id = request_id.clone();
                        async move {
                            if only_push {
                                // 整仓 publish 在「没有 dirty 路径」时只推，不新开提交。
                                engine.resource_publish(repo.key(), Some(&message)).await
                            } else {
                                engine.repo_commit(&repo_key, &sent, &message, &request_id).await
                            }
                        }
                    })
                    .await
                })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.resources.publish.busy[i] = false;
                match res {
                    Ok(Ok(_)) => {
                        this.resources.publish.one = false;
                        this.resources.publish.picked.remove(&(repo, name.clone()));
                        this.resources.publish.unit_diff.remove(&(repo, name.clone()));
                        if let Some(input) = this.resources.publish.message.clone() {
                            input.update(cx, |st, cx| st.set_value("", window, cx));
                        }
                        this.notify(format!("{name}：已提交并推送"), NoticeKind::Info, cx);
                        this.load_resources(true, cx);
                    }
                    Ok(Err(e)) => this.resources.publish.err[i] = Some(format!("{e}")),
                    Err(e) => this.resources.publish.err[i] = Some(format!("任务挂了：{e}")),
                }
                let _ = window;
                cx.notify();
            });
        })
        .detach();
    }

    /// 右上角「发布」：只发当前选中这一条。开那一层小表单（输入框第一次用时建）。
    pub(crate) fn resource_publish_one_open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.resources.publish.message.is_none() {
            let input = cx.new(|cx| InputState::new(window, cx).placeholder("提交说明（可空）"));
            let sub = cx.subscribe_in(&input, window, |_, _, ev: &InputEvent, _, cx| {
                if matches!(ev, InputEvent::Change) {
                    cx.notify();
                }
            });
            self.resources.write_subs.push(sub);
            input.update(cx, |st, cx| st.focus(window, cx));
            self.resources.publish.message = Some(input);
        }
        self.resources.publish.one = true;
        cx.notify();
    }

    /// 关掉右上角那一层（不动已勾选的、也不清说明）。
    pub(crate) fn resource_publish_one_close(&mut self, cx: &mut Context<Self>) {
        self.resources.publish.one = false;
        cx.notify();
    }

    /// 发布**一个**仓里勾选的那几条（仓片抽屉）。
    ///
    /// 走 `POST /v1/repos/{repo}/commit` 而不是 `POST /v1/{kind}/publish`：后者把仓里所有
    /// dirty 路径一起提交，勾选就成了摆设。没勾的改动留在工作区，下次再发。
    pub(crate) fn resource_publish_selected(
        &mut self,
        repo: Repo,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(reason) = self.resource_write_gate("POST", &format!("/v1/repos/{}/commit", repo.repo_key())) {
            self.notify(reason, NoticeKind::Error, cx);
            return;
        }
        let Some(engine) = self.engine.clone() else {
            self.notify("还没连上引擎", NoticeKind::Error, cx);
            return;
        };
        let units = repo_units(self, repo);
        let picked: Vec<RepoPendingUnit> = units
            .into_iter()
            .filter(|u| self.resources.publish.is_picked(repo, &u.name))
            .collect();
        if picked.is_empty() {
            return;
        }
        let mut paths: Vec<String> = Vec::new();
        for u in &picked {
            // unpushed 单元没有可提交的路径（见 `unit_commit_paths`）。
            for p in &unit_commit_paths(u) {
                if !paths.contains(p) {
                    paths.push(p.clone());
                }
            }
        }
        // 一条路径都没有 = 勾的全是「已提交没推」：没有要提交的，只剩推。
        // 那时不走 `commit`（空 paths 内核直接 400），改走整仓 `publish` 的推送那一半。
        let only_push = paths.is_empty();
        let message = self
            .resources
            .publish
            .batch_message
            .as_ref()
            .map(|i| i.read(cx).value().trim().to_string())
            .filter(|m| !m.is_empty())
            .unwrap_or_else(|| default_message(repo).to_string());
        let request_id = format!(
            "desk-{}-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos(),
            std::process::id()
        );
        let i = PublishState::idx(repo);
        self.resources.publish.busy[i] = true;
        self.resources.publish.err[i] = None;
        cx.notify();

        cx.spawn_in(window, async move |this, cx| {
            let Some(handle) = crate::TOKIO.get().cloned() else { return };
            let repo_key = repo.repo_key().to_string();
            let sent = paths.clone();
            let res = handle
                .spawn(async move {
                    // 网络层失败按同一个锚静默重发（see `publish_retry`）。
                    publish_retry(|| {
                        let engine = engine.clone();
                        let repo_key = repo_key.clone();
                        let sent = sent.clone();
                        let message = message.clone();
                        let request_id = request_id.clone();
                        async move {
                            if only_push {
                                // 只有已提交没推：整仓 publish 走「没有 dirty 路径 → 只推」那条。
                                engine.resource_publish(repo.key(), Some(&message)).await
                            } else {
                                engine.repo_commit(&repo_key, &sent, &message, &request_id).await
                            }
                        }
                    })
                    .await
                })
                .await;

            let _ = this.update_in(cx, |this, window, cx| {
                this.resources.publish.busy[i] = false;
                match res {
                    Ok(Ok(v)) => {
                        let pushed = v.get("pushed").map(|p| !p.is_null()).unwrap_or(false);
                        for u in &picked {
                            this.resources.publish.picked.remove(&(repo, u.name.clone()));
                            this.resources.publish.unit_diff.remove(&(repo, u.name.clone()));
                        }
                        this.resources.publish.unit = None;
                        if let Some(input) = this.resources.publish.batch_message.clone() {
                            input.update(cx, |st, cx| st.set_value("", window, cx));
                        }
                        this.notify(
                            if pushed {
                                format!("{}仓：已提交并推送", repo.label())
                            } else {
                                format!("{}仓：已提交，远端没推上去", repo.label())
                            },
                            NoticeKind::Info,
                            cx,
                        );
                        this.load_resources(true, cx);
                    }
                    Ok(Err(e)) => this.resources.publish.err[i] = Some(format!("{e}")),
                    Err(e) => this.resources.publish.err[i] = Some(format!("任务挂了：{e}")),
                }
                let _ = window;
                cx.notify();
            });
        })
        .detach();
    }
}

/// 确认层：不可逆的动作多走一步才够得到。
pub(crate) fn render_confirm(desk: &Desktop, cx: &mut Context<Desktop>) -> AnyElement {
    let Some(c) = desk.resources.confirm.as_ref() else {
        return div().into_any_element();
    };
    // 回滚的确认层是 460 宽 + 红框点名草稿（demo 定稿），跟这一层通用形状不同 ——
    // 分派到 `ext_history`，别在这里再长一个 if 分支的三种变体。
    if c.act == ConfirmAct::Rollback {
        return crate::ext_history::render_roll_confirm(desk, cx);
    }
    let busy = c.busy;
    let err = c.err.clone();
    let danger = c.danger();
    // 批量三条要列全部所选 + 引用警告，420 装不下 —— 宽到 480（Desk#68 票面）。
    let batch = c.is_batch();
    let width = if batch { 480. } else { 420. };

    div()
        .absolute()
        .inset_0()
        .flex()
        .items_center()
        .justify_center()
        .bg(rgba(t().p.scrim))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(t().d(10.))
                .w(t().d(width))
                .p(t().d(20.))
                .rounded(t().r(12.))
                .bg(rgb(t().p.overlay))
                .shadow_lg()
                .child(
                    div()
                        .text_size(t().fs(13.5))
                        .text_color(rgb(text_color()))
                        .child(c.title()),
                )
                .child(
                    div()
                        .text_size(t().fs(12.))
                        .line_height(t().d(18.))
                        .text_color(rgb(t().p.text_2))
                        .child(c.body()),
                )
                .when(batch, |el| {
                    let act = desk.resources.confirm.as_ref().map(|c| c.act);
                    el.when_some(act, |el, act| el.child(crate::ext_batch::confirm_extra(desk, act)))
                })
                .when_some(err, |el, e| {
                    el.child(
                        div()
                            .text_size(t().fs(11.))
                            .text_color(rgb(t().p.danger_fg))
                            .child(e),
                    )
                })
                .child(
                    div()
                        .flex()
                        .justify_end()
                        .gap(t().d(8.))
                        .child(
                            ghost_btn("res-confirm-no", "取消").on_click(cx.listener(
                                |this, _: &ClickEvent, _, cx| {
                                    this.resource_confirm_no(cx);
                                },
                            )),
                        )
                        .child(
                            div()
                                .id("res-confirm-yes")
                                .flex()
                                .items_center()
                                .justify_center()
                                .h(t().d(28.))
                                .px(t().d(12.))
                                .rounded(t().r(7.))
                                .text_size(t().fs(11.5))
                                .bg(rgb(if danger { t().p.danger } else { t().p.accent }))
                                .text_color(rgb(t().p.on_accent))
                                .hover(|el| el.opacity(0.9))
                                .child(if busy {
                                    "处理中…".to_string()
                                } else {
                                    c.yes_label()
                                })
                                .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                    this.resource_confirm_yes(window, cx);
                                })),
                        ),
                ),
        )
        .into_any_element()
}

// ── 仓片抽屉（仓库级）──────────────────────────────────────────────────

/// 底部仓片上方那张抽屉：这个仓待发布的每一处改动，勾选后一次提交。
///
/// 与详情右上角「发布」不是同一个东西（demo `publish-picker` 方案 C 定稿）：
/// 这里管一整个仓（页签换仓、多选、一次一条提交），那里只管当前这一条。
/// 长得也不一样：抽屉是清单 + 底部动作条，单条那层是一张小表单。
pub(crate) fn render_publish_drawer(desk: &Desktop, cx: &mut Context<Desktop>) -> AnyElement {
    let st = &desk.resources.publish;
    if !st.open {
        return div().into_any_element();
    }
    let repo = st.tab;
    let units = repo_units(desk, repo);
    let idx = PublishState::idx(repo);
    let busy = st.busy[idx];
    let err = st.err[idx].clone();
    let picked = st.picked_count(repo, &units);
    let probe = &desk.resources.probe[idx];

    // 头一行：仓名 + 分支 + 处数。仓名照仓片的写法（「Nous-Library / Skill」）。
    let status = probe.status.as_ref();
    let short_repo = match repo {
        Repo::Skills => "Skill",
        Repo::Prompts => "Prompt",
        Repo::Extensions => "Extension",
    };
    let branch = status
        .and_then(|s| s.branch.clone())
        .filter(|b| !b.is_empty())
        .unwrap_or_else(|| "—".into());

    let mut head = div()
        .flex()
        .items_center()
        .gap(t().d(8.))
        .px(t().d(11.))
        .pt(t().d(10.))
        .pb(t().d(8.))
        .border_b(t().d(1.))
        .border_color(rgb(t().p.line_soft))
        .child(
            div()
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .w(t().d(14.))
                .h(t().d(14.))
                .text_color(rgb(t().p.text_2))
                .child(
                    Icon::empty()
                        .data(crate::resources::GH_MARK)
                        .with_size(Size::Size(t().d(14.))),
                ),
        )
        .child(
            div()
                .text_size(t().fs(12.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(text_color()))
                .child("发布改动"),
        )
        .child(
            div()
                .font_family("JetBrainsMono")
                .text_size(t().fs(10.))
                .text_color(rgb(muted()))
                .child(format!("{branch} · {} 处", units.len())),
        )
        .child(div().flex_1())
        .child(
            div()
                .id("res-pub-close")
                .cursor_pointer()
                .px(t().d(4.))
                .rounded(t().r(4.))
                .text_size(t().fs(13.))
                .text_color(rgb(muted()))
                .hover(|el| el.bg(rgb(t().p.hover)).text_color(rgb(text_color())))
                .child("×")
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.close_publish_drawer(cx);
                })),
        );
    head = head.child(div()).flex_shrink_0();

    // 页签：三个仓各一个，带处数。右边先放「在浏览器打开」（有 remote 才画，
    // 跟仓片那个 ↗ 同一口径），再放「全选这一仓」（只在有单元时出现）。
    let mut tabs = div()
        .flex()
        .items_center()
        .gap(t().d(2.))
        .px(t().d(7.))
        .py(t().d(6.))
        .border_b(t().d(1.))
        .border_color(rgb(t().p.line_soft));
    for r in Repo::all() {
        let i = PublishState::idx(r);
        let n = desk.resources.probe[i]
            .pending
            .as_ref()
            .map(|p| nous_engine::pending_unit_count(r, &p.units))
            .unwrap_or(0);
        let on = r == repo;
        tabs = tabs.child(
            div()
                .id(ElementId::Name(format!("res-pub-tab-{}", r.repo_key()).into()))
                .flex()
                .items_center()
                .gap(t().d(4.))
                .px(t().d(7.))
                .py(t().d(3.))
                .rounded(t().r(5.))
                .cursor_pointer()
                .text_size(t().fs(11.))
                .text_color(rgb(if on { t().p.accent_fg } else { t().p.text_2 }))
                .when(on, |el| el.bg(rgb(t().p.accent_soft)))
                .hover(|el| el.bg(rgb(if on { t().p.accent_soft } else { t().p.hover })))
                .child(r.label().to_string())
                .child(
                    div()
                        .text_size(t().fs(9.))
                        .text_color(rgb(if n > 0 { t().p.warn } else { muted() }))
                        .child(format!("{n}")),
                )
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.resource_publish_tab(r, cx);
                })),
        );
    }
    let remote = status.and_then(|s| s.remote.clone()).filter(|r| !r.is_empty());
    tabs = tabs.child(div().flex_1());
    if let Some(remote) = remote {
        let tip = remote.clone();
        tabs = tabs.child(
            div()
                .id("res-pub-remote")
                .cursor_pointer()
                .px(t().d(5.))
                .rounded(t().r(4.))
                .text_size(t().fs(10.))
                .text_color(rgb(muted()))
                .hover(|el| el.bg(rgb(t().p.hover)).text_color(rgb(text_color())))
                .child("在浏览器打开 ↗")
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.open_repo_remote(remote.clone(), cx);
                })),
        );
    }
    if !units.is_empty() {
        tabs = tabs.child(
            div()
                .id("res-pub-all")
                .cursor_pointer()
                .px(t().d(5.))
                .rounded(t().r(4.))
                .text_size(t().fs(10.))
                .text_color(rgb(muted()))
                .hover(|el| el.bg(rgb(t().p.hover)).text_color(rgb(text_color())))
                .child(if picked == units.len() { "全不选" } else { "全选这一仓" })
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.resource_publish_toggle_all(repo, cx);
                })),
        );
    }

    // 清单：一行一条单元，行首方框 + 名字 + 类别 + `+a −d`。
    let mut list = div()
        .id("res-pub-units")
        .flex()
        .flex_col()
        .overflow_y_scroll()
        .min_h(t().d(44.))
        .max_h(t().d(240.))
        .px(t().d(5.))
        .py(t().d(3.));
    if units.is_empty() {
        // 三态各说各的：在等（说清在等什么）/ 空 / 拉失败了（原样错误，不翻译）。
        let phase = if probe.failed {
            crate::states::Phase::failed("仓状态拉不到 —— 检查引擎连接后重试")
        } else if probe.loading || probe.pending.is_none() {
            crate::states::Phase::loading("正在读这个仓的待发布清单")
        } else {
            crate::states::Phase::empty("这个仓没有待发布的改动", None::<String>)
        };
        list = list.child(crate::states::inline(phase));
    }
    for u in &units {
        let name = u.name.clone();
        let on = st.is_picked(repo, &u.name);
        let open = st.unit.as_ref().is_some_and(|(r, n)| *r == repo && *n == u.name);
        let diff = st.unit_diff.get(&(repo, u.name.clone()));
        let (add, del): (usize, usize) = diff
            .map(|d| {
                (
                    d.lines.iter().map(|(_, _, a, _)| a).sum(),
                    d.lines.iter().map(|(_, _, _, d)| d).sum(),
                )
            })
            .unwrap_or((0, 0));
        let cat = u
            .paths
            .first()
            .and_then(|p| p.rsplit_once('/').map(|(c, _)| c.to_string()))
            .filter(|c| !c.is_empty())
            .unwrap_or_else(|| "未分类".into());
        if open {
            let mut rows = div().flex().flex_col().pl(t().d(20.)).pb(t().d(4.));
            match diff {
                Some(d) if d.loading => rows = rows.child(
                    div().text_size(t().fs(10.)).text_color(rgb(muted())).child("在读文件…"),
                ),
                Some(d) if d.err.is_some() => rows = rows.child(
                    div()
                        .text_size(t().fs(10.))
                        .text_color(rgb(t().p.danger_fg))
                        .child(d.err.clone().unwrap_or_default()),
                ),
                Some(d) => {
                    for (path, st, a, del) in &d.lines {
                        rows = rows.child(
                            div()
                                .flex()
                                .items_center()
                                .gap(t().d(6.))
                                .py(t().d(2.))
                                .font_family("JetBrainsMono")
                                .text_size(t().fs(9.5))
                                .text_color(rgb(t().p.text_2))
                                .child(
                                    div()
                                        .w(t().d(9.))
                                        .text_color(rgb(match *st {
                                            "A" => t().p.accent_fg,
                                            "D" => t().p.danger,
                                            _ => t().p.warn,
                                        }))
                                        .child(st.to_string()),
                                )
                                .child(div().flex_1().min_w(t().d(0.)).truncate().child(path.clone()))
                                .child(div().text_color(rgb(t().p.accent_fg)).child(format!("+{a}")))
                                .child(div().text_color(rgb(t().p.danger)).child(format!("−{del}"))),
                        );
                    }
                }
                None => {}
            }
            list = list.child(rows);
        }
        let click_name = name.clone();
        list = list.child(
            div()
                .id(ElementId::Name(format!("res-pub-unit-{}-{name}", repo.repo_key()).into()))
                .flex()
                .items_center()
                .gap(t().d(7.))
                .px(t().d(6.))
                .py(t().d(6.))
                .rounded(t().r(5.))
                .cursor_pointer()
                .when(open, |el| el.bg(rgb(t().p.accent_soft)))
                .hover(|el| el.bg(rgb(if open { t().p.accent_soft } else { t().p.hover })))
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.resource_publish_unit(repo, click_name.clone(), cx);
                }))
                .child(crate::ext_batch::box_mark(
                    if on { crate::ext_batch::Tri::All } else { crate::ext_batch::Tri::None },
                    false,
                ))
                // 方框只管勾选，点它不该顺手展开详情（一行两种语义最容易误点，
                // 同 `ext_batch::row` 的读法）。
                .on_click(cx.listener({
                    let n = name.clone();
                    move |this, _: &ClickEvent, _, cx| {
                        cx.stop_propagation();
                        this.resource_publish_toggle(repo, &n, cx);
                    }
                }))
                .child(
                    div()
                        .min_w(t().d(0.))
                        .truncate()
                        .text_size(t().fs(11.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(text_color()))
                        .child(name.clone()),
                )
                .child(
                    div()
                        .flex_none()
                        .max_w(t().d(110.))
                        .truncate()
                        .text_size(t().fs(10.))
                        .text_color(rgb(muted()))
                        .child(cat),
                )
                .child(div().flex_1())
                // 增删是 `pending/diff` 现算的：没拉过就不画 0/0（那会像是「没改动」），
                // 画一条「点开就有」。拉过才给数字。
                .when(diff.is_some(), |el| {
                    el.child(
                        div()
                            .flex_none()
                            .font_family("JetBrainsMono")
                            .text_size(t().fs(9.5))
                            .text_color(rgb(t().p.accent_fg))
                            .child(format!("+{add}")),
                    )
                    .child(
                        div()
                            .flex_none()
                            .font_family("JetBrainsMono")
                            .text_size(t().fs(9.5))
                            .text_color(rgb(t().p.danger))
                            .child(format!("−{del}")),
                    )
                })
                .when(diff.is_none(), |el| {
                    el.child(
                        div()
                            .flex_none()
                            .text_size(t().fs(9.5))
                            .text_color(rgb(muted()))
                            .child(if u.ahead_commits > 0 {
                                format!("{} 条已提交没推", u.ahead_commits)
                            } else {
                                "点开看文件".to_string()
                            }),
                    )
                }),
        );
    }

    // 底部：说明 + 提醒 + 按钮。
    let rest = units.len().saturating_sub(picked);
    // 勾中的单元里有没有真路径：一条都没有就只剩「推」这件事。
    let has_paths = units
        .iter()
        .any(|u| st.is_picked(repo, &u.name) && !unit_commit_paths(u).is_empty());
    let msg = st.batch_message.clone();
    let mut foot = div()
        .flex()
        .flex_col()
        .gap(t().d(6.))
        .px(t().d(7.))
        .py(t().d(8.))
        .border_t(t().d(1.))
        .border_color(rgb(t().p.line_soft));
    foot = foot.child(
        div()
            .flex()
            .items_center()
            .gap(t().d(6.))
            .child(
                div()
                    .text_size(t().fs(10.5))
                    .text_color(rgb(t().p.text_2))
                    .child(format!("已选 {picked} 项")),
            )
            // 勾了「已提交没推」的单元也不白勾：那条没有文件可提交，提交完接着推。
            .when(picked > 0 && !has_paths, |el| {
                el.child(
                    div()
                        .text_size(t().fs(10.))
                        .text_color(rgb(muted()))
                        .child("只有「已提交没推」，没有要提交的文件"),
                )
            })
            .child(div().flex_1())
            .when(picked > 0 && rest > 0, |el| {
                el.child(
                    div()
                        .text_size(t().fs(10.))
                        .text_color(rgb(t().p.warn))
                        .child(format!("没勾的 {rest} 项留在工作区")),
                )
            }),
    );
    if let Some(msg) = msg {
        foot = foot.child(
            div()
                .border(t().d(1.))
                .border_color(rgb(t().p.line))
                .rounded(t().r(6.))
                .child(Input::new(&msg).appearance(true)),
        );
    }
    if let Some(e) = err {
        foot = foot.child(
            div()
                .text_size(t().fs(10.5))
                .text_color(rgb(t().p.danger_fg))
                .child(e),
        );
    }
    foot = foot.child(
        div()
            .flex()
            .items_center()
            .gap(t().d(6.))
            .child(div().flex_1())
            .child(
                btn("res-pub-cancel", "取消", false).on_click(cx.listener(
                    |this, _: &ClickEvent, _, cx| {
                        this.close_publish_drawer(cx);
                    },
                )),
            )
            .child({
                let b = btn(
                    "res-pub-go",
                    &if busy {
                        "发布中…".to_string()
                    } else if picked > 0 && has_paths {
                        format!("发布 {picked} 项")
                    } else if picked > 0 {
                        "推送".to_string()
                    } else {
                        "发布".to_string()
                    },
                    picked > 0 && !busy,
                );
                if picked > 0 && !busy {
                    b.on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        this.resource_publish_selected(repo, window, cx);
                    }))
                } else {
                    b
                }
            }),
    );

    div()
        .id("res-pub-drawer")
        .absolute()
        .left(t().d(6.))
        .right(t().d(6.))
        .bottom(t().d(80.))
        .flex()
        .flex_col()
        .max_h(t().d(460.))
        .rounded(t().r(9.))
        .border(t().d(1.))
        .border_color(rgb(t().p.line))
        .bg(rgb(t().p.panel))
        .shadow_lg()
        .child(head)
        .child(tabs)
        .child(list)
        .child(foot)
        .into_any_element()
}

// ── 单条发布（详情右上角「发布」）──────────────────────────────────────

/// 只发当前选中这一条的小表单：这一条的文件清单 + 说明 + 取消 / 发布。
///
/// 与仓片抽屉刻意不同形：抽屉是仓库的清单（多选、页签、一条提交），这里是一次一个
/// 条目的小表单。两个按钮管的事不一样，长得一样反而让人以为它们等价。
pub(crate) fn render_publish_one(desk: &Desktop, cx: &mut Context<Desktop>) -> AnyElement {
    let Some(sel) = desk.resources.selected.as_ref() else {
        return div().into_any_element();
    };
    let kind = sel.kind_of();
    let repo = kind.repo();
    let name = sel.name_of().to_string();
    let unit = repo_units(desk, repo).into_iter().find(|u| u.name == name);
    let diff = desk
        .resources
        .publish
        .unit_diff
        .get(&(repo, name.clone()));

    let mut card = div()
        .id("res-pub-one")
        .flex()
        .flex_col()
        .gap(t().d(8.))
        .p(t().d(10.))
        .rounded(t().r(9.))
        .border(t().d(1.))
        .border_color(rgb(t().p.line))
        .bg(rgb(t().p.panel_alt))
        .child(
            div()
                .flex()
                .items_center()
                .gap(t().d(6.))
                .text_size(t().fs(12.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(text_color()))
                .child(format!("发布 {name}"))
                .child(div().flex_1())
                .child(
                    div()
                        .id("res-pub-one-x")
                        .cursor_pointer()
                        .px(t().d(4.))
                        .rounded(t().r(4.))
                        .text_size(t().fs(12.))
                        .text_color(rgb(muted()))
                        .hover(|el| el.bg(rgb(t().p.hover)).text_color(rgb(text_color())))
                        .child("×")
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.resource_publish_one_close(cx);
                        })),
                ),
        );

    // 文件清单：有拉到就逐行画，没拉到就说「还没拉」，不画 0 行冒充空改动。
    card = card.child(
        div()
            .flex()
            .flex_col()
            .rounded(t().r(7.))
            .border(t().d(1.))
            .border_color(rgb(t().p.line_soft))
            .bg(rgb(t().p.panel))
            .when_some(diff, |el, d| {
                let mut rows = el;
                for (path, st, a, del) in &d.lines {
                    rows = rows.child(
                        div()
                            .flex()
                            .items_center()
                            .gap(t().d(7.))
                            .px(t().d(8.))
                            .py(t().d(5.))
                            .border_b(t().d(1.))
                            .border_color(rgb(t().p.line_soft))
                            .font_family("JetBrainsMono")
                            .text_size(t().fs(10.5))
                            .text_color(rgb(t().p.text_2))
                            .child(
                                div()
                                    .w(t().d(10.))
                                    .text_color(rgb(match *st {
                                        "A" => t().p.accent_fg,
                                        "D" => t().p.danger,
                                        _ => t().p.warn,
                                    }))
                                    .child(st.to_string()),
                            )
                            .child(div().flex_1().min_w(t().d(0.)).truncate().child(path.clone()))
                            .child(div().text_color(rgb(t().p.accent_fg)).child(format!("+{a}")))
                            .child(div().text_color(rgb(t().p.danger)).child(format!("−{del}"))),
                    );
                }
                rows
            })
            .when(diff.is_none(), |el| {
                el.child(
                    div()
                        .px(t().d(8.))
                        .py(t().d(7.))
                        .text_size(t().fs(10.5))
                        .text_color(rgb(muted()))
                        .child("文件级增删还没拉到 —— 打开仓片抽屉看这一条的清单"),
                )
            }),
    );

    if let Some(msg) = desk.resources.publish.message.clone() {
        card = card.child(
            div()
                .border(t().d(1.))
                .border_color(rgb(t().p.line))
                .rounded(t().r(6.))
                .child(Input::new(&msg).appearance(true)),
        );
    }

    card = card.child(
        div()
            .flex()
            .items_center()
            .gap(t().d(6.))
            .child(
                div()
                    .text_size(t().fs(10.))
                    .text_color(rgb(muted()))
                    .child("只发这一条，别处不动"),
            )
            .child(div().flex_1())
            .child(ghost_btn("res-pub-one-cancel", "取消").on_click(cx.listener(
                |this, _: &ClickEvent, _, cx| this.resource_publish_one_close(cx),
            )))
            .child({
                let b = btn("res-pub-one-go", "发布", unit.is_some());
                if unit.is_some() {
                    b.on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        this.resource_publish_one(repo, name.clone(), window, cx);
                    }))
                } else {
                    b
                }
            }),
    );

    card.into_any_element()
}

// ── 小工具 ─────────────────────────────────────────────────────────────

/// 仓的根目录：落盘预览和状态栏都要写全路径，只写相对路径等于让人猜。
pub(crate) fn repo_root(desk: &Desktop, repo: Repo) -> String {
    let r = &desk.resources;
    match repo {
        Repo::Skills => r
            .skills
            .as_ref()
            .and_then(|s| s.root.clone())
            .unwrap_or_else(|| "…".into()),
        Repo::Prompts => r
            .prompts
            .as_ref()
            .and_then(|p| p.root.clone())
            .unwrap_or_else(|| "…".into()),
        Repo::Extensions => r
            .exts
            .as_ref()
            .and_then(|e| e.repo.as_ref())
            .and_then(|v| v.get("path"))
            .and_then(|v| v.as_str())
            .map(str::to_owned)
            .unwrap_or_else(|| "…".into()),
    }
}

/// 这条是不是还没进 HEAD。**只看引擎给的 pending 清单**，不在客户端推算。
/// `tracked` 为 `None`（引擎不查 git）时一律当「不知道」，不当作未提交。
pub(crate) fn is_untracked(kind: Kind, name: &str, desk: &Desktop) -> bool {
    let r = &desk.resources;
    match kind {
        Kind::Skill => r
            .skills
            .as_ref()
            .and_then(|s| s.skills.iter().find(|x| x.name == name))
            .is_some_and(|s| s.tracked == Some(false)),
        Kind::Prompt => r
            .prompts
            .as_ref()
            .and_then(|p| p.prompts.iter().find(|x| x.name == name))
            .is_some_and(|p| p.tracked == Some(false)),
        Kind::Ext => r
            .exts
            .as_ref()
            .and_then(|e| e.repo.as_ref())
            .and_then(|v| v.get("drift"))
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
    }
}
