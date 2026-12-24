# 本地四版本资源准备与 CAS 打包规范

[返回协作约定](../AGENTS.md) · [工作流指南](workflow.md) · [分级测试计划](testing.md) · [架构设计](architecture.md)

> [!IMPORTANT]
> 本仓库**只提供 100% 纯 Rust 引擎源码、脚本工具与文档，不包含也不分发任何版权游戏资产**。所有游戏归档、贴图、体素、音乐、过场视频与战役地图均须由用户使用合法拥有的本地副本自行准备。

## 四版本本地目录结构

默认资源根目录为仓库根目录下的 `resources/`（已在 `.gitignore` 中永久屏蔽，绝不纳入版本控制），也可通过环境变量 `RA_RESOURCES` 指向任意独立磁盘目录。各版本保留原始目录结构即可，在区分大小写的文件系统上请按如下目录名组织：

```text
resources/
├── ra2-vanilla/                # 1. 红警原版（Red Alert 2 v1.006，键名 ra2）
│   ├── ra2.mix                 # 核心规则、界面与建筑/单位归档（加密 MIX）
│   ├── language.mix            # 本地化字符串表（ra2.csf）与字体
│   ├── maps01.mix / maps02.mix # 盟军（17 关）与苏军（17 关）原版战役地图
│   ├── multi.mix / theme.mix   # 对战地图与经典配乐（另含 40 张官方 .mmx）
│   └── game.exe / ra2.exe      # 仅用于只读元信息与 Win32 对照，引擎不执行 32 位 PE
├── republic-of-china/          # 2. 共和国之辉（Republic of China，键名 roc）
│   ├── expand01.mix            # 共和国之辉扩展覆写归档（NEW MIX 格式）
│   ├── expand02.mix            # 共和国之辉单位/图标扩展归档（OLD TD MIX 格式）
│   ├── Ecache01.mix            # 补充缓存归档
│   ├── rules.ini / art.ini     # 中国阵营规则（1,245 节）与美术（1,326 节）覆写
│   ├── ra2.csf                 # 简体中文字符串与任务文本表（v3，4,489 条）
│   └── ...                     # 可为独立完整副本，或仅放置相对原版的增量覆写文件
├── yuris-revenge/              # 3. 尤里的复仇（Yuri's Revenge v1.001，键名 yr）
│   ├── ra2md.mix               # 尤里资料片核心归档（rulesmd.ini / artmd.ini）
│   ├── langmd.mix              # 资料片字符串表（ra2md.csf）
│   ├── mapsmd03.mix            # 资料片战役地图（盟军 + 苏军共 14 关）
│   ├── expandmd01.mix          # 官方 v1.001 补丁归档（另含 multimd/thememd/.yro）
│   └── gamemd.exe / RA2MD.exe  # 仅用于只读参考校验，引擎不执行 32 位 PE
└── mental-omega/               # 4. 心灵终结（Mental Omega 3.3.6，键名 mo）
    ├── expandmo95..99.mix      # 心灵终结核心资产、101 关战役与简体中文（expandmo98.mix）
    ├── MapsMO/                 # 挑战、合作与标准模式地图（1,556 文件）
    ├── INI/                    # 规则与模式配置目录（48 文件，含 Ares 扩展标签）
    ├── RA2MO.ini               # 客户端与默认配置
    └── Ares.dll / Syringe.exe  # 仅作版本特征识别；纯 Rust 引擎原生兼容 Ares/Phobos 扩展语义，不加载 DLL
```

### 四版本叠加、去重与实时热切换规则

- **红警原版（`ra2` → `ra2-vanilla`）**：基础层，提供 RA2 核心地形、单位、配乐与盟苏双线 34 关战役。
- **共和国之辉（`roc` → `republic-of-china`）**：零 DLL 注入的纯数据覆写层（约 2.36 MiB 增量，通过 `ra2.csf` 与 `rules.ini` 将 `[Confederation]` 映射为中国阵营并新增 58 个 INI 节）。无论目录放增量包还是独立完整副本，打包器均通过 BLAKE3 内容摘要与原版自动去重。
- **尤里的复仇（`yr` → `yuris-revenge`）**：资料片层，按 `*md.mix` → `rulesmd.ini` / `artmd.ini` 优先级挂载，并复用原版共享地形与基础资产。
- **心灵终结（`mo` → `mental-omega`）**：以尤里的复仇 1.001 为基础层叠加 `expandmo95..99.mix`、`INI/` 与 `MapsMO/`（实测 MO 3.3.6 包含 1,448 个 `Ares.dll` 钩子与 99 个辅助补丁，不含 `Phobos.dll`）；纯 Rust 引擎在规则层与 Lua 5.4 脚本层原生吸收其核心 Ares（及后续 Phobos）扩展语义，**绝不加载任何 32 位 Windows DLL**，在 Windows/macOS/Linux 64 位与 WebAssembly 中完全一致运行。
- **同标签页随时无感切版**：打包后生成四份差异清单 `dist/manifests/{ra2,roc,yr,mo}.json` 与共享内容池 `dist/cas/blobs/<blake3>`。在网页端点击左侧边栏或携带 `?edition=ra2|roc|yr|mo` 切换版本时，加载器仅卸载旧版本独有条目并按需拉取目标版本增量差异，已驻留于内存或 IndexedDB（`ra-cas-v1`）的共享资产零重复下载。

```bash
# 如本地资源存放在仓库外部目录，可通过环境变量覆盖默认路径
export RA_RESOURCES="$HOME/Games/red-alert-resources"
```

### 打包并在本地运行

`tools/build_assets.py` 只读访问资源目录，产物写入被忽略的 `dist/`；`tools/server.py` 默认监听回环地址 `127.0.0.1:18770`（避开同机兄弟项目 `lf2-web` 占用的 `18765`），端口被占用时可显式传入其他端口与可选的 dist 目录：

```bash
# 默认读取 resources/（或环境变量 RA_RESOURCES），--boot-only 仅生成启动包与清单，较快
python3 tools/build_assets.py --dist dist --boot-only
# 编译 Wasm 并同步网页壳到 dist/
python3 tools/build_engine.py --release
# 启动 http://127.0.0.1:18770/?edition=ra2|roc|yr|mo
python3 tools/server.py
# 自定义端口：python3 tools/server.py <port> [dist_dir]
```

未挂载任何本地资源（零资产）时，引擎回退到内置 `96×96` 合成战术地图，仅用于验证操作、渲染与确定性；挂载并打包本地资源后，遭遇战与战役会加载当前版本的真实地图与战役触发器。

## 内容寻址存储（CAS）打包规范

传统 `.MIX` 是巨型黑盒归档，四个版本之间存在大量重复的地形瓦片、通用音效、贴图和配乐。Red Alert Web 的资产管线会将本地四版本资产解包并转换为按内容哈希寻址的共享存储结构（输出至被忽略的 `dist/`）：

| 输出路径 | 作用与格式说明 |
| --- | --- |
| `dist/manifests/<edition>.json` | 四个版本（`ra2-vanilla`、`republic-of-china`、`yuris-revenge`、`mental-omega`）各自的逻辑虚拟文件系统清单，记录逻辑路径到内容哈希的映射、MIX 优先级与战役索引。 |
| `dist/cas/blobs/<blake3>` | 按 BLAKE3 内容摘要命名的去重资产块；四版本间完全相同的贴图、瓦片、体素与音频只存储和传输一份。 |
| `dist/cas/atlases/` | 经空白像素裁剪（bounding-box trim）与调色板索引（R8）重排后的紧凑精灵图集与 VXL 预烘焙方向图集。 |
| `dist/cas/audio/` | 从 Westwood/IMA ADPCM 转换的无损 Delta-PCM 或高压缩 Opus 音轨与 EVA 语音包。 |
| `dist/asset_report.json` | 汇总四版本识别结果、原始体积、跨版本去重率、Zstd-19 压缩后体积、缺失项与隔离告警。 |

### 打包优化原则

1. **跨版本内容去重**：基于子文件级 BLAKE3 摘要消除 `ra2-vanilla`、`republic-of-china`、`yuris-revenge` 与 `mental-omega` 间的重复资产，切换版本时仅增量加载差异摘要。
2. **紧凑 R8 索引与裁剪**：SHP/TMP 贴图保持单字节调色板索引（不展开为 4 字节 RGBA8）并裁剪四周透明留白，配合 Zstd-19 压缩大幅降低磁盘、下载与显存占用。
3. **不修改原始资源**：打包脚本只读访问 `resources/`，所有产物均输出到 `dist/`；重新打包时自动清理不再被任何清单引用的孤儿 blob。

## 网络动态资源与角色包安全规范

除本机四版本基础包外，引擎支持通过网络或本地目录动态挂载自定义 Mod / 单位 / 战役包（`pack.json` + `blobs/<sha256>`，浏览器端缓存至 IndexedDB `ra-cas-v1`）。任何远程或第三方包在挂载入运行态前，必须依次通过**四重安全防线**：

1. **POSIX 路径净化**：严格拒绝绝对路径、`..` 路径穿越、反斜杠与非法控制字符，所有虚拟路径限定在隔离命名空间下。
2. **解压前内容哈希校验**：在解压任何 Zstd/压缩流之前，先对原始字节流校验声明的 SHA-256 / BLAKE3 摘要，不匹配即刻丢弃。
3. **`Read::take` 解压炸弹上限**：按清单声明尺寸与单资源硬上限（`Read::take(limit)`）限制解压输出字节数，防止恶意压缩炸弹耗尽内存。
4. **Lua 沙箱预检**：包内附带的纯 Lua 单位/武器/战役脚本在只读 `_ENV` 沙箱中受严格指令配额（Fuel）与堆内存硬上限约束完成预编译与声明校验，通过后方可在帧边界原子挂载。

## 常见问题排查

- **提示找不到某版本核心 MIX**：检查是否多套了一层解压目录（例如 `resources/ra2-vanilla/RA2/ra2.mix`），确保核心文件直接位于版本目录下，并核对文件名大小写。
- **共和国之辉或心灵终结缺少基础地形/音效**：增量包需要与对应的基础版本目录（`ra2-vanilla` 或 `yuris-revenge`）同时存在于同一 `resources/` 根目录下。
- **误触 `git status` 担心大文件入库**：`/resources/`、`/dist/` 及所有 `.mix`/`.bag`/`.shp`/`.vxl`/`.tmp`/`.bik`/`.csf`/`.exe`/`.dll` 均已列入 `.gitignore`；切勿使用 `git add -f` 强行追踪，也切勿在根目录运行 `git clean -fdx`。
