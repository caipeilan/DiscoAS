# 开发、测试与发布

本文档只记录当前开发流程。架构与行为契约见 [ARCHITECTURE.md](ARCHITECTURE.md)；版本历史见 [CHANGELOG](../CHANGELOG.md)。历史验证记录已归档，不作为当前命令来源。

## 环境

- Windows 10 1809 或更新版本 / Windows 11，x64。
- Node.js 与 npm、Rust MSVC 工具链、Visual Studio C++ 生成工具、WebView2。
- Tauri Windows 前置条件：<https://v2.tauri.app/start/prerequisites/#windows>。

### 网易云音乐登录

安装 Node.js 18 或更新版本，在网易云音乐开放平台申请 App ID 和 Private Key，通过官方 CLI 完成配置。[网易云音乐 CLI 安装与配置](https://github.com/NetEase/skills/tree/master/ncm-cli-setup)

```powershell
npm install -g @music163/ncm-cli
ncm-cli configure
```

当前账号通过控制台管理。执行 `account login NeteaseCloudMusic` 打开 CLI 的二维码窗口，用网易云音乐 App 扫码，再用 `account list` 查询登录状态及推荐歌单。手动更新推荐歌单会重新取得当前推荐，开启启动更新时会刷新已启用的来源。播放器沿用桌面客户端播放流程。

## 目录

| 目录 | 内容 |
| --- | --- |
| `app/` | React 前端、Tauri 桌面适配、安装器、构建脚本和前端测试 |
| `crates/discoas-core/` | 不依赖桌面环境的 Rust 核心及示例 |
| `extensions/browser/` | Chrome、Edge、Firefox 播放扩展 |
| `extensions/spotify/` | Spicetify 桥接模板与测试 |
| `assets/` | Logo、默认问号封面、彩蛋资源 |
| `docs/` | 架构、开发、控制台参考 |

`release/`、依赖、构建输出和 `.local-*` 是本地目录，不进入公开源码。仓库根 `user_data/` 是旧数据，不随源码整理移动；新版数据在系统应用配置目录。不得把账号、Cookie、配对 token、用户缓存或本地 AI 指引提交到公开源码。

## 运行

在仓库根执行：

```powershell
cd app
npm ci
npm run tauri dev
```

只做浏览器预览：

```powershell
cd app
npm run dev
```

浏览器预览可检查布局、设置草稿和外观；托盘、透明窗口、快捷键注册、自启、播放器唤起、客户端隔离和最小化仍需 Windows 原生验收。

## 类型检查与构建

```powershell
cd app
npx tsc --noEmit
npm run build
```

`npm run build` 会先执行 `tsc`，再用 Vite 打包前端。Rust 侧按改动范围执行：

```powershell
cargo check --manifest-path ../crates/discoas-core/Cargo.toml --offline
cargo test  --manifest-path ../crates/discoas-core/Cargo.toml --offline
cargo test  --manifest-path src-tauri/Cargo.toml --lib --offline
cargo fmt   --manifest-path src-tauri/Cargo.toml -- --check
```

`--offline` 要求依赖已缓存；首次下载依赖时可省略。公网探针默认按测试配置跳过，不要为了跑测试改真实用户数据。

## 测试选择

全部测试脚本以 [app/package.json](../app/package.json) 为准。常用分组：

| 改动范围 | 检查 |
| --- | --- |
| 共享类型、旧消息兼容 | `npm run test:transport`；Rust 模型/设置/缓存序列化测试 |
| 设置、控件、数值、主题、布局 | `npm run test:preferences`、`test:settings-layout`、`test:controls`、`test:numeric`、`test:theme` |
| 皮肤及跨窗口外观 | `test:theme`、`test:settings-layout`、`test:preferences`、`test:transport`、`test:hand`、`test:media`、`test:tray`；桌面 `settings::gui_setting`；原生主窗口、发现和手牌日夜切换 |
| 发现、本地选歌、动画 | `npm run test:discovery`、`test:keyboard`、`test:motion` |
| 封面、来源、歌单、历史 | `npm run test:covers`、`test:source`、`test:library`、`test:history` |
| 缓存设置、磁盘复用与清理 | `npm run test:cache`、`test:preferences`、`test:transport`；核心 `image_cache`、`history`、`core::cache`；桌面 `services::desktop_preferences`、`services::library` |
| 手牌布局/动画/区域 | `npm run test:hand`，或分开跑 `test:hand:layout`、`test:hand:motion`，以及 `node --test tests/handRegions.test.mjs` |
| 自动出牌 | `npm run test:auto-hand`、`test:settings-layout`、`test:browser`、`test:preferences`，以及手牌动画/区域检查 |
| 浮窗播放栏与封面大小 | `npm run test:media`、`test:hand`、`test:transport`、`test:preferences`、`test:settings-layout`；桌面 `desktop::media_session` 与 `settings::gui_setting`；原生提示层级、拖动与穿透 |
| 控制台 | `npm run test:console`；需要本机接口集成时用 `npm run test:console:native` |
| 使用引导/创建手牌 | `npm run test:onboarding`；核心 `platforms::track_input`、`hand`，桌面 `desktop::onboarding` |
| 托盘、更新、安装器 | `npm run test:tray`、`test:updates`、`test:installer` |
| 浏览器/Spotify 扩展 | `npm run test:browser` / `npm run test:spotify` |
| niconico 来源与网页播放 | `test:source`、`test:browser`、`test:connections`、`test:library`、`test:history`、`test:auto-hand`、`test:transport`；核心 `platforms::niconico`、`platforms::source`、`platforms::track_input`、`core::discover`；桌面 `services::browser_bridge`、`desktop::console::sources` |
| 启动动画 | `npm run test:startup` |

启动焦点修改需在隔离 Windows 实例覆盖普通启动、仅托盘启动和 `--background`：启动前在其他程序输入，连续记录从窗口创建、开屏出现与消失到 6 秒兜底之后的前台窗口，确认无瞬时激活或键盘输入转移。检查开屏鼠标穿透、托盘和单实例二次启动主动唤起、主窗口点击输入；前端动画测试只覆盖配置及动画完成逻辑，不能替代原生焦点验收。

2026-11-12 原生焦点验收：普通、仅托盘、`--background`、使用引导、暂停开屏脚本后触发原生 6 秒兜底，共五种隔离场景各监听 12 秒。前台切换事件中 DiscoAS 激活次数均为 0，结束时前台窗口与键盘焦点仍在原编辑器；普通及引导启动正常播放动画，托盘及后台模式播放后保持主窗口隐藏。主动二次启动产生 1 次预期激活；托盘“歌单与设置”点击恢复主窗口聚焦，搜索框实际输入通过。启动配置与原动画测试 5 项、桌面偏好相关测试 11 项通过；记录保存在本地 `.local-qa/`。

补充检查：

- 控制台生成物必须与代码一致：`node scripts/generate-console-docs.mjs --check`（在 `app/` 执行）。
- 修改共享流程时，跑受影响的调用方，不只跑单个页面。
- 样式/动画先做可交互预览或截图确认，再进入打包；浏览器预览不等于原生验收。

控制台回归在 Rust 侧按命令目录验证文本参数解析及帮助入口。运行 `npm run test:console:native -- <隔离目录>` 前，先用 `DISCOAS_TEST_ROOT` 启动独立调试实例，目录必须位于仓库的 `.local-qa/` 下。仅使用可丢弃的数据，关闭 AUTO、清空发现快捷键并开启本机 API。脚本会导入本地音频、修改设置、清空手牌和历史，并在测试期间清空手牌快捷键。

## 原生 QA

原生验收使用隔离数据目录，验证空选禁止应用、同平台多选去重、跨平台恢复手牌、推荐歌单的删除入口与浮窗外部穿透。实账号扫码、推荐响应及红心写入需要已配置开放平台的 CLI。

niconico 验收使用独立 `DISCOAS_TEST_ROOT`，真实网页操作、响应样本和截图保存在 Git 忽略的 `.local-qa/`：

- 检查公开视频链接、`nico.ms`、视频 ID、公开 mylist 的导入、刷新、来源互斥、封面、历史、发现及手动收牌；分页失败必须保留之前的来源文件。常规单元测试使用人工构造的最小元数据，不依赖真实列表内容。
- 扩展更新至 0.5.2 后重新加载现有 Chrome/Edge 或 Firefox 扩展，确认允许访问 `www.nicovideo.jp`，再刷新播放页。测试复用受控标签页、播放确认、暂停、进度/结束与 AUTO，检查快速切歌、断线、数字频道别名、站内自动续播、浏览器禁止自动播放以及无关标签页隔离。`direct` 模式只验证打开官方播放地址。
- 广告识别目前按页面声明时长与实际媒体时长比较；广告与正片时长相近时可能无法区分，需真实站点验收后再调整。2026-11-13 的浏览器站点安全策略阻止访问 niconico 播放页，本轮记录扩展模拟验证结果，真实网页实播保留为待验收项。

2026-11-13 niconico 接入验证：前端相关测试 147 项、核心测试 268 项通过（原有公网测试等 15 项忽略），类型检查、前端构建及控制台文档一致性检查通过。公开 mylist `12682175` 实测返回 23 项，导入 21 个公开视频，2 项记为不可用，投稿者和封面可读。Windows 后端 `cargo check --lib` 通过；完整桌面测试编译因系统提交内存不足、页面文件太小而中断。独立本地测试入口直接引用实际 `services/browser_bridge.rs`，6 项本机通道测试通过，包含两类浏览器扩展来源的 niconico 派发与播放确认。该入口、响应样本和截图均在 `.local-qa/niconico-20261113/`，不进入 Git。本轮按用户要求仅本地提交、不打包；真实网页实播保留为待验收项。


调试构建可把应用根和 `user_data` 指向隔离目录：

```powershell
$env:DISCOAS_TEST_ROOT = "D:\some\existing\absolute\dir"
```

要求目录已存在且为绝对路径；正式 Release 不读取该变量，也不构成便携模式。QA 数据必须预先放置专用来源、偏好和封面，结束时只清理本轮明确创建的文件。

调试入口还支持：

- `--qa-create-hand`：启动后打开创建手牌界面。
- `--qa-auto-off`：启动后临时关闭 AUTO。

原生验收重点：托盘真实点击/失焦/多屏 DPI、透明窗口穿透、快捷键注册、自启、客户端唤起/最小化/独立桌面、播放确认和手牌锁定。浏览器预览不能替代这些检查。

2.1.5 发现卡牌：

- 使用同一批封面对照经典与四套皮肤的常态、鼠标悬停、键盘选中，核对卡宽高、卡间距、封面内距和文字居中。日夜截图覆盖宽窗，以及模拟 175% 像素比例的窄窗、两行长标题和滚动至最后一张卡。检查月光的错位框和角标、阿伏伽德罗的收尖赭线，以及替换按钮与卡间空隙的命中。截图和测量记录位于本地 `.local-qa/discovery-skins-215/`。
- `test:theme`、`test:discovery`、`test:keyboard`、`test:motion`、`test:installer` 共 55 项通过，TypeScript 检查及前端构建通过。
- 175% DPI 的 Windows 隔离实例使用本地音频覆盖五套皮肤、七轮浮窗开合，核对卡牌绘制与指针命中、键盘选中、卡间空隙及两种取消方式。月光-德彪西的键盘替换、阿伏伽德罗的替换按钮分别在日夜模式验证通过。

2.1.5 阿伏伽德罗皮肤：

- 使用同组测试歌单与封面对照日间、夜间和跟随系统，覆盖皮肤草稿的放弃、保存后跨窗口同步，以及旧配置回退。窄窗和高 DPI 重点看品牌字标、长标题、滚动条和行内操作。
- 检查发现卡在键盘选中、鼠标悬停和替换时的分隔线。封面下方的笔触应完整可见，按钮和卡间空隙沿用原有命中边界。同步抽查手牌、浮窗播放栏和托盘。
- 相关前端回归 149 项和桌面 GUI 设置测试 7 项通过。TypeScript 检查、前端构建和 Rust 检查通过。175% DPI 的隔离 Windows 实例验证了外观草稿放弃、保存后发现窗口同步、键盘选中和本地歌曲替换。正式前端的浏览器截图另外覆盖窄窗、长标题、最右侧卡片、手牌、浮窗播放栏和托盘。截图和验证记录位于本地 `.local-qa/avogado6-215/`。

2.1.4 手绘皮肤浮窗播放栏：

- `test:hand` 38 项、`test:transport` 10 项和桌面 Rust `desktop::hand_dock` 2 项通过，TypeScript 类型检查及前端构建通过。新增几何回归覆盖两套皮肤的左右纸边、50%／100%／200% 封面、100%／125%／175%／200% DPI，校验了经典尺寸和物理像素向外取整。
- Windows 隔离调试程序构建成功。WebView2 创建窗口时报 `0x80080005`，原生贴边绘制、皮肤切换、拖动、控件点击和穿透仍待实机核验。已展示基于实际皮肤素材与窗口尺寸的前后示意，本轮跳过安装器打包。

2.1.3 皮肤：

- `gui.skin` 支持 `classic`（经典）、`curry-udon`（咖喱乌冬面）和 `indigestion`（消化不良）；旧文件缺失或未知标识回退经典。皮肤选择沿用外观草稿，保存后同步其他窗口，放弃更改恢复已保存皮肤；字体、字号、缩放、位置、倾斜和 Liquid 参数保持独立。皮肤列表为固定高度滚动区域，仅展示缩略图和名称。
- 经典继续读取旧卡牌配色；另两套皮肤通过样式变量覆盖日夜配色，切换和保存均保留磁盘中的旧颜色字段。这些兼容字段在控制台只读，设置页没有颜色编辑器。手绘表面以伪元素分别绘制连续纸底与静态墨线蒙版，两层共享坐标并向外延展；消化不良原素材的透明外沿已统一裁去，墨线透明度保留双层笔触密度。输入框与滚动容器在自身边界内使用着色 SVG。主窗口透明宿主为外框和附近控件保留空间，手绘皮肤关闭原生阴影，消化不良纸边向外渐隐；经典恢复原生阴影。素材位于 `app/src/assets/skins/`，不增加布局观察器、卡牌节点或点击区域。
- 2026-11-14：相关前端测试（设置、主题、布局、控件、消息、手牌、媒体、托盘、控制台、发现、键盘、动画、引导、安装器）、桌面设置测试 7 项、核心测试 268 项通过，原有 15 项核心测试忽略；类型检查、前端构建和控制台文档一致性检查通过。
- Windows 优化 QA 实例使用独立应用标识、数据目录和 WebView 缓存，在 175% DPI 核验经典/咖喱乌冬面的日夜外观、草稿与放弃、保存后手牌/浮窗同步、普通发现替换及两张本地手牌展示；旧颜色字段逐项比较一致。记录在本地 `.local-qa/skins-20261114/`。
- 2026-11-15：“消化不良”及两套手绘皮肤的边界修正通过相关前端测试 106 项（最终按修改文件复查的 25 项包含在内）、桌面 GUI 设置测试 7 项、核心测试 268 项，原有 15 项核心测试忽略；类型检查、前端构建及控制台文档一致性检查通过。隔离 Windows 实例在 175% DPI 核验主窗口与设置分组轮廓、皮肤列表滚动、日夜草稿、放弃及保存同步、手牌与播放栏、输入框与弹出选择菜单、夜间托盘、普通发现替换和 Escape 取消；旧四组配色、字体与六项缩放保持。原生截图和检查记录在 `.local-qa/skins-complete-20261114/`；多屏 DPI 与手牌拖动未在本轮复测。
- 2026-11-15 边缘修正：70 项主题、布局、控件、桌面桥接、手牌、媒体及安装策略检查与 23 项偏好/草稿保存检查通过，类型检查和前端构建通过。当时的皮肤边框预览使用真实样式，对照深浅棋盘背景、日夜、75%–150% 卡牌、正反面、播放/控制栏和主窗口纸边。隔离 Windows 实例在 175% DPI 核验两套皮肤的静止手牌与浮窗、消化不良主窗口无系统绿色边线、经典草稿与放弃恢复、普通发现替换/取消，以及普通手牌短距离横向拖回；旧四组配色逐项保持。记录在 `.local-qa/skin-frame-20261115/`；未复测多屏 DPI 和拖动持有期间的逐帧轮廓。

2.1.3 游戏窗口适配：

- 按改动范围执行 `test:keyboard`、`test:discovery`、`test:hand`、`test:transport`、`test:media`、`test:motion`、`test:startup`，以及桌面 Rust `desktop::` 筛选；新增检查覆盖普通发现的原生按键确认/替换、全屏窗口边界和临时落点恢复。前端构建确认 Tauri 命令类型与调用保持一致。
- 原生对照覆盖 Terraria 低于桌面分辨率的全屏，以及 Stardew Valley、The Binding of Isaac 的无边框全屏。记录前台窗口、游戏位置/最小化状态、实际显示模式、发现窗口和浮窗的尺寸与缩放。检查连续开关、关闭动画中重开、动画恢复、方向键选歌、空格收牌、Escape 退出和退出后的键盘释放。
- 分辨率往返检查常驻浮窗回到可见区域、恢复桌面后回到原物理落点，且 `hand/dock.json` 内容不变；屏幕边缘的原有吸附继续保持。多屏 DPI、拖动中切换显示器与真实播放器唤起仍需对应硬件和客户端验收。
- 本轮使用独立应用标识与数据目录，播放来源使用专用本地音频；原始记录保存在本地 `.local-qa/game-ux-213-20261113/`。完整交付的安装器验收沿用发布流程；本轮按用户要求只本地提交，暂不打包。

2.1.1 浮窗与播放器验收：

- 对外观调整先展示实际 Windows 浮窗截图，再进入测试与打包。浮窗开发预览用于检查四象限、换侧、长标题、空会话和主题；设置页以保存后的实际浮窗为调整依据。
- 在 Windows 检查顶部与任务栏上沿落点、位置恢复、100%/125%/150%/200% DPI、多屏负坐标与跨屏拖动。确认两行及动画完整绘制、间隙可点击到后方窗口、换侧和快速反向不移动 Logo 锚点。
- 在设置调整封面大小，检查设置页已移除示意预览、保存后浮窗同步、放弃草稿、重新启动后的值和旧配置默认 100%；文字和按钮大小保持稳定。将播放栏移到提示/对话框所在区域，检查“设置已保存”等信息可见、退出过渡后层级恢复，以及失焦不抢前台、不跳桌面。
- 对实际媒体客户端检查原始歌名/作者、封面更新、暂停与播放互斥、只在 AUTO 开启时显示下一首，以及客户端退出/重启后重新绑定；支持能力以上报为准。验证迟到封面不会覆盖新曲目。
- 模拟锁定期间连续曲目信息、解锁刷新未返回又进入新锁、旧封面迟到和刷新失败：播放栏保留当前配置的神秘封面与 `???`，只有当前解锁后的新采样可以揭晓。`test:media` 覆盖刷新竞态、轻量事件封面合并及锁定展示；原有切歌判断代码保持不变。
- 性能检查先审区域扫描、IPC、封面读取和拖动渲染路径：静止时停止动画扫描，按钮颜色/Logo 动画不持续触发区域测量；暂停/继续不重读或重传封面；拖动位置不刷新整棵播放栏。需要量化帧率时再记录同机负载和帧时间，代码优化不能替代帧率实测结论。
- 托盘播放器项分别检查未运行显示“打开”、已运行（含托盘驻留）显示“重启”、平台图标、真实路径、无目标禁用和失败反馈；通用协议指向其他程序时不得启动错误客户端。检查菜单显示“打开”后客户端自行启动仍只打开，以及菜单展开后切换来源不操作其他平台。Rust 筛选 `desktop::client_restart`、`desktop::tray_menu`，前端执行 `test:tray`、`test:transport`。可用只读忽略探针检查本机注册入口；原生打开/重启探针仅接受 `DISCOAS_PLAYER_FIXTURE_ROOT` 下的专用进程夹具，按完整路径隔离真实播放器。网易云独立桌面规避步骤需在真实桌面切换场景验证，并单独记录其他客户端效果。
- 平台图标的 mask 样式由 `PlatformIcon.css` 随组件加载；检查独立托盘入口，不依赖主窗口 `App.css` 的副作用。

## 性能复测

固定同一机器、显示器刷新率、DPI、渲染模式和测试数据；采用优化编译及正式前端。原生 QA 构建使用独立应用标识，避免与已安装版本的单实例互相唤起。除 `DISCOAS_TEST_ROOT` 外，同时设置 `WEBVIEW2_USER_DATA_FOLDER` 到仓库外的临时目录（如 `%TEMP%\discoas-qa\webview`），隔离 WebView 缓存；截图/渲染用的 `--user-data-dir` 同样放 `%TEMP%\discoas-qa\edge`，不要落在仓库内。

在仓库根准备已有的专用数据目录后，可编译优化 QA 实例：

```powershell
$env:TAURI_CONFIG = '{"identifier":"com.caipeilan.discoas.performance-qa","productName":"DiscoAS Performance QA"}'
cargo build --manifest-path app/src-tauri/Cargo.toml --release --features tauri/custom-protocol --offline --config 'profile.release.package.discoas.debug-assertions=true'
Remove-Item Env:TAURI_CONFIG
$env:DISCOAS_TEST_ROOT = "D:\some\existing\absolute\qa"
$env:WEBVIEW2_USER_DATA_FOLDER = "$env:TEMP\discoas-qa\webview"
$env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS = "--remote-debugging-port=9234"
Start-Process app/src-tauri/target/release/discoas.exe -WindowStyle Hidden
```

先按上面的前端构建步骤准备 `app/dist`。该 QA 构建仅为应用包启用调试隔离入口，核心仍优化编译；实际发布执行正常 NSIS 流程，正式包不读取 `DISCOAS_TEST_ROOT`。

- 测试数据：10/100 张普通手牌、10,000 条历史、10,000 首本地来源快照、10 张不同封面；另保留真实数据副本作对照。关闭 AUTO、全局快捷键、启动联网更新及预加载，抽歌使用本地元数据和封面。
- 每次连续开合 20 次，操作间隔 300ms；记录实际总时长、WebView rAF 间隔 P95/最大值、超过 33.4ms 的次数、长任务、布局时间，以及区域 IPC 请求数。静止时检查没有持续几何扫描，结束后检查最终命中范围和穿透。
- 完整与带版本的状态/历史各读 30 次，分别记录首次、后续耗时和序列化大小；历史页首访与再次进入分开，文字出现与封面完成分开。原有完整接口和新接口都要验证。
- 内存按应用及其 WebView 子进程组统计私有提交内存；工作集之和会重复计入共享页，不能当作独占内存。对比同一实例的卡牌动画结束、收起、拖动结束与隐藏状态，检查临时合成提示及拖拽 DOM 已释放。手工 GC 结果单列。
- CPU、内存与耗时采样依次进行，避免构建、自动测试和截图同时干扰。rAF 表示渲染线程调度间隔，不能直接替代 GPU 实际呈现统计。

2026-11-11 的 2.1.1 基线：Windows 11 build 26300、Ryzen 7 7840H、RTX 4050 Laptop、165Hz、175% DPI。100 张手牌开合 P95 42.4ms、最大 127.3ms；浮窗开合 20 次约 621 个区域请求；10,000 条历史完整读取 P95 64.4ms、3.15MB。测试记录及本机数据副本保留在本地 `.local-qa/`，不进入公开源码。

2.1.2 同机复测：未变化的来源状态回包约 9.9KB，未变化的历史回包 29 字节、P95 约 2ms；浮窗开合 20 次约 267 个区域请求。十张手牌实际拖动 P95 约 6.2ms，未出现超过 33.4ms 的间隔；百张压力场景的一轮 P95 为 36.4ms、最大 78.9ms，仍有长帧。松手后原生拖拽窗口的卡牌 DOM 为零，动画结束后的临时合成提示已清除。

2026-12-11 浮窗拖动复测使用单屏 165 Hz、175% DPI、10 张手牌和 240 Hz 的同一物理指针轨迹。每轮取中间 2 秒，通过 Win32 窗口坐标统计位移频率和更新间隔。改动后，浮窗展开和收起的中位更新频率均从 53 次/秒升到 107 次/秒，与同轮手牌一致。浮窗展开的间隔 P95 为 10.25 ms，收起为 10.15 ms。浮窗带播放栏跨过屏幕中线后成功换边，松手时验证了屏幕边缘吸附、落点保存和透明区域穿透。

回归目标：100 卡开合 P95 尽量控制在 16.7ms 内，超过 33.4ms 的比例低于 1%；区域请求至少减半；相同版本历史不重传数组。按实际结果报告达到情况，不能用目标代替测量。

缓存验收增加以下场景：

- 10/30/100 卡各开合三轮；折叠结束后原生窗口隐藏、卡牌命中移除，2 秒后 DOM 释放；快速展开取消释放计时器，独立拖动、神秘翻面和迟到动画保持原规则。
- 10,000 条历史，25 张封面冷/热读分别记录；跨页面再次进入时分别测文字和封面完成时间，并记录重复请求数。刷新、删除、编辑和清理后验证旧结果不能写回。
- 本机 HTTP 夹具请求一次后停止服务，重建缓存实例再读同一 URL，验证命中磁盘；渲染读取在缓存缺失时不联网。验证本地图片替换、损坏图片、容量淘汰、0 MiB 关闭磁盘缓存和清理期间迟到下载。
- 在隔离数据目录通过设置保存上下限及不同缓存地址，检查草稿、保存失败、取消目录选择、当前目录清理、无所有权标记的已占用目录与无关文件保留。只对专用 QA 缓存点击清理。
- 用同一批封面和相同窗口状态记录进程树私有内存与工作集；工作集求和可能重复计入共享页。区分首次启动、热态和百卡压力后的状态；新增缓存默认预算 64 MiB，以同场景私有内存增量不超过约 100 MiB 为复测目标。

2026-11-12 缓存优化复测采用上述机器与 10,000 条历史、25 项可见记录、10 张不同图片的夹具，默认磁盘预算 1 GiB、可保留图片内存预算 64 MiB：

| 项目 | 优化前（`17e85d8`） | 本轮结果 |
|---|---|---|
| 未变化的来源状态，热读 P95 | 11ms | 3.6ms |
| 25 项历史封面传输量 | 2,188,729 字节 | 886,616 字节，同页图片按内容合并为 10 张 |
| 25 项历史封面热读，中位 / P95 | 40.5 / 44.1ms | 9.4 / 29.2ms（30 次）；P95 仍高于 20ms 目标 |
| 历史页再次进入，封面完成 | 97–110ms | 固定夹具末轮 37–50.2ms；本轮其他采样最高 65.2ms |
| 十张手牌实际拖动，rAF P95 | 6.2ms | 6.2ms，25 秒内无超过 33.4ms 的间隔 |

百张手牌采用同会话前端对照：旧前端 `17e85d8` 的三轮开合 P95 均为 48.4ms，新前端为 42.5–48.4ms；两者共用本轮原生后端。百卡仍有长帧，尚未达到 16.7ms 目标。跨天的负载差异较大，不能把不同日期的单轮值作为严格增益。

十张展开手牌与万条历史页面的热态进程树私有内存约 880.9 MiB，手动 GC 后约 790.4 MiB；工作集求和分别约 1147.5 / 1049.5 MiB。此前压力后记录为 802.4 / 760.5 MiB，采样阶段不同，不作为严格内存增量。配置预算约束可保留图片，当前页面、解码图片及 WebView 本身的内存另计。

原生验收确认：歌曲封面首次下载一次，应用重启后直接命中磁盘；更换缓存地址、容量限制、拒绝占用目录、清理后不联网回退和无关文件保留均通过。清理保持历史文件内容及递增读取版本；折叠结束原生窗口隐藏、十张卡牌无命中，保留期结束 DOM 归零，重新展开恢复命中。松手后拖动窗口卡牌 DOM 与临时合成提示归零。完整原始记录保留在本地 `.local-qa/`。

### 2.1.5 历史封面与常驻内存

原生复测使用独立应用标识、数据目录和 WebView2 缓存，Windows x64、175% DPI、10,000 条历史。按时间倒序读取四页，每页 25 首，前 100 首配不同的 320 px 本地原图。首次读取清空夹具中的封面缓存，重启后复用同一份磁盘缓存，再对第一页连续热读 30 次。界面复测从歌单进入历史，记录文字与封面出现的时间，翻四页后回歌单，按退出历史页后 2、10、25、60 秒读取应用和 WebView2 进程树的私有提交内存。截图检查 48 逻辑像素的历史封面及占位。原始记录位于本地 `.local-qa/cover-optimization-215/`，基线位于 `.local-qa/cover-memory-215/`。

| 25 项封面 IPC | 原图 | 160 px 缩略图 |
|---|---:|---:|
| 冷读中位数（4 页） | 221.6 ms | 48.8 ms |
| 重启后每页首次读盘中位数（4 页） | 24.2 ms | 13.1 ms |
| 重启后热读 P95（30 次） | 23.8 ms | 23.5 ms |
| 第一页传输量 | 1,656,208 字节 | 355,728 字节 |
| 读取四页后的原生图片缓存 | 11.04 MiB | 2.36 MiB |
| 100 项历史封面磁盘合计 | 4.73 MiB | 5.74 MiB |

| 原生界面单轮对照 | 原图 | 缩略图与按页留存 |
|---|---:|---:|
| 首次进入到文字出现 | 191 ms | 199 ms |
| 首次进入到 25 张封面就绪 | 545 ms | 331 ms |
| 离开 60 秒后再进入到封面就绪 | 164 ms | 105 ms |
| 离开 25 秒后的主 WebView 渲染进程私有提交内存 | 105.4 MiB | 82.8 MiB |
| 离开 60 秒后的主 WebView 渲染进程私有提交内存 | 103.0 MiB | 79.9 MiB |
| 离开 25 / 60 秒后的进程树私有提交内存 | 646 / 632 MiB | 632 / 618 MiB |

本轮进程树启动空闲值为 479 / 442 MiB，主要差异在 GPU 进程。进程树的绝对值只记录单轮表现，主渲染进程从空闲到退出 60 秒后的增量为 61.1 / 43.2 MiB。回到历史页时，候选版从磁盘或原生图片缓存重新读取封面。

原生缓存验收中，旧历史接口返回相同的原规格封面。清理将缩略图从 100 张降至 0 张，100 张原封面及历史 JSON 内容保留，再读取第一页生成 25 张。核心测试覆盖替换原图后的缩略图换键。手牌以 10、30 张为主要回归，100 张只做短轮，三个样本各完成 6 次快速重开，最终收起后卡牌 DOM 归零。

原生窗口候选分别比较托盘首次展开和四次普通发现开合。托盘按需创建使首开由约 45 ms 升至 958 ms。保留托盘预热后，缩小隐藏的发现浮窗使四次重新打开均恢复 2069 × 1116 逻辑像素和中心卡牌命中，收起 25 秒后的私有提交内存为 535 MiB，基线为 527 MiB。两项候选都已撤回。

## 2.2.1 发现缓存验收

- `discovery_service::tests::web_details` 将网易云和 QQ 的详情请求定向到本机临时端口。验证跨平台同 ID 隔离、歌单更新、混合批次只请求缺失 ID、30 天过期、损坏缓存修复及清理期间的迟到响应。
- 连续 50 次在收到详情请求后取消发现，再取消同时等待同一首歌的预加载和前台发现。检查没有额外重试、占位卡或历史写入，恢复后可正常预加载。
- 分别模拟 HTTP 和平台业务码 405、429。验证主发现、迷你发现及预加载共用同平台冷却，使用测试时钟检查 `Retry-After` 到期后恢复。
- `weighted_displays_keep_legal_preloads_and_replenish_one_at_a_time` 对三种加权模式各连续发现 12 次。`ranked_discovery_requests_one_new_batch_per_display` 用本机网易云模拟接口预加载 10 批，每批 3 张普通卡和 1 张神秘卡。开启去重和最近 20 首入选排除，连续展示 5 次，每次补满后总计应有 15 次详情请求、60 首不同的曲目和 20 条历史。
- 用测试时钟检查后台同平台两次请求至少相隔 500 ms，等待期间前台能先取得同曲详情。模拟业务码 405 后检查已就绪卡保留、神秘位从重启后的磁盘缓存补齐，以及排除后只展示有效卡。
- 排查连续发现时对照用户数据目录的 `logs/errors.log` 和 `logs/discovery.log`。前者记录平台与错误码，后者按主发现和迷你发现分开计数，记录入队、出队、准备、历史排除及队列重置等事件。发现日志达到 256 KiB 后轮换，保留上一份。`queued` 是等待批数，`generation` 是队列代次。`memory`、`disk` 统计 Web 歌曲详情缓存命中次数，`foreground`、`background` 统计前台与后台调用 Web 详情接口的次数，包含重试。一批多首合并请求计一次，统计范围不含封面。计数在进程内累加，比较同一 `scope` 的两行取差值。
- 验证 0、1、5、6、39 批和拒绝 40 批。39 批各 15 张，出队后补回一批，按顺序取完并检查 600 首不重复、封面完整。另测关闭磁盘缓存后第 6 批的封面。
- Windows 隔离实例使用 650 首测试曲目、每批 15 张约 216 KiB 的封面。5 批与 39 批分别准备 75 和 585 张封面。39 批切换为磁盘引用后，主进程私有内存从 214.0 MiB 降到 87.6 MiB，5 批为 72.2 MiB。各连续打开 8 次，卡面可用耗时中位数分别约 872 ms 和 850 ms。原始结果保存在 `.local-qa/v221/`。

## 发布

NSIS 在 `.onInit` 设置当前用户上下文后调用 `DISCOAS_CAPTURE_AUTOSTART`，在维护页面可能卸载旧版之前读取启动项。已有安装记录、WiX 迁移或显式 `/UPDATE` 时，缺少启动项即按关闭处理。安装结束时 `DISCOAS_APPLY_AUTOSTART` 按最终目录写入启动命令，与桌面端一致，包含参数后最多 260 个 UTF-16 代码单元。

在 `app/` 运行 `npm run test:installer` 检查安装策略。Windows 上已安装 Tauri NSIS 工具时，测试会编译启动项宏，在当前用户的随机临时注册表分支中验证首次安装、同版本重装、先卸旧版再变更路径和显式更新。测试结束后删除该分支。缺少编译器时此项跳过。

在 `app/` 执行：

```powershell
npm run release:windows
```

脚本要求 Windows x64 和稳定的 `x.y.z` 版本号，执行 `tauri build --bundles nsis`，校验产物为 PE AMD64，并输出到仓库根：

```text
release/DiscoAS_<version>_x64-setup.exe
release/DiscoAS_<version>_x64-setup-full.exe
```

变体：

```powershell
npm run release:windows -- --normal-only
npm run release:windows -- --full-only
```

- 普通包：WebView2 缺失或低于最低版本时，从微软下载并安装/升级运行时。
- 完整包：嵌入微软 WebView2 x64 离线安装器，不需要现场下载运行时。
- 最低 WebView2：`109.0.0.0`。
- NSIS 为 currentUser 安装，不需要管理员权限；语言为简体中文、繁体中文、英语。
- 安装器在下载/运行 WebView2 或卸载旧版前检查 Windows 10 1809（build 17763）及以上、原生 AMD64；Windows Server 与 ARM64 不支持。
- 完整包准备默认读取 `.local-release/MicrosoftEdgeWebView2RuntimeInstallerX64.exe`，也可用环境变量指定：

```powershell
$env:DISCOAS_WEBVIEW2_INSTALLER = "C:\Downloads\MicrosoftEdgeWebView2RuntimeInstallerX64.exe"
npm run release:windows
```

准备脚本会校验微软 Authenticode 签名。构建需要网络下载依赖；发布/推送由维护者明确执行，构建脚本不会推送或发布。

## 贡献与 Git

- 说明改动目的、实际验证结果和仍待原生验收的行为。
- 保持旧数据兼容、来源互斥、预加载版本隔离、事件锁顺序和设置草稿。
- 核心不得依赖 Tauri 或 Windows API。
- 根 `README.md` 由用户维护；发现链接、平台列表或数据目录问题只报告，不自行修改。
- Git 默认只在本地保存和提交；未得到用户明确许可，不推送、不创建 PR、不上传 GitHub。
