# MiGate

MiGate 使用 Rust 和 `rs-matter` 构建 Matter Bridge，目标是将米家（Xiaomi/MIoT）设备映射为标准 Matter 设备，接入 Apple Home 等生态。

支持 Apple Silicon Mac 及使用 systemd 和 Avahi 的 Debian/Ubuntu（ARM64、x86_64），可从源码本机构建、前台运行或配置开机自启。首次通过局域网小米主中枢确定米家自有家庭，随后从云端目录接入受支持的插座、墙壁开关负载回路、灯光、米家原生灯组、窗帘、风扇、空调、浴霸、环境测量与状态功能。通用能力按实际服务和属性分别识别，不需要型号白名单。同一设备可有多个控制功能、多个同类功能实例，以及测量、门窗或运动等组合，具体以设备描述为准。人体存在只接入整机状态，`xiaomi.sensor_occupy.p1` 不展开分区。

功能识别与通信接口分层：初始 IP 局域网直连支持 `dmaker.fan.p5c` 的标准 MIoT 属性、`lumi.acpartner.mcn02` 通过共用旧 miIO 转换器和内置映射进行的读写，以及 `yeelink.bhf_light.v13` 在同一连接上的标准 MIoT 属性、`set_bh_mode` 低挡命令和 `get_prop` 共享反馈读组。其他型号能否识别为某种功能，不代表已支持该型号的直连协议；BLE 和代理子设备沿用既有中枢或云端路径，不通过 IP 直连。直连沿用同一设备及既有功能、身份、名称、端点和配对，不增加电功率功能。

控制与读取正常按中枢（`hub`）→ 直连（`direct`）→ 云端（`cloud`）选择可用路径；中枢业务降级时优先直连和云端，中枢恢复后重新获得优先级，用户控制保留原有中枢后备。云端读取向设备请求当前值；通知独立选择可用的中枢或云端，直连读写成功不表示存在直连推送。可读状态同时通过实际可用路径周期读取，以补充通知；窗帘约 10 秒，风扇核心状态及浴霸标准属性与共享读组约 16 秒，其他状态约 60 秒。控制后的反馈读取和灯光、灯组及渐变已有回读继续沿用；控制回执不等待刷新，也不重放控制。详见[运行指南](docs/running.md)与[已知限制](docs/known-limitations.md)。

能力描述样本包括插座 `cuco.plug.v3`、`xiaomi.plug.04`、`zimi.plug.zncz01`、`qmi.plug.psv3`，灯具 `devcea.light.ls2307`、`yeelink.light.light3`、`yeelink.light.ml9`、`yeelink.light.spot2`、`xiaomi.light.ceil04`、`xiaomi.light.bar2`、`lemesh.light.wy0c15`，窗帘 `xiaomi.curtain.acn010`，风扇 `dmaker.fan.p5c`，空调伴侣 `lumi.acpartner.mcn04`，浴霸 `yeelink.bhf_light.v13`，以及温湿度传感器 `miaomiaoce.sensor_ht.t6`、`xiaomi.sensor_ht.new3pr` 和门窗、运动、存在等设备的公开描述。内置补丁处理已确认的差异：`ls2307` 的跨服务 RGB 和颜色模式、`cuco.plug.cp7pd` 的开关 1、开关 2、USB 三个独立通道与总控刷新，已支持 `dmaker` 风扇的直吹模式与风速行为，`lumi.acpartner.mcn04` 的空调状态与控制范围，`lumi.acpartner.mcn02` 的旧 miIO 直连映射，以及 `yeelink.bhf_light.v13` 的暖风、两路共享反馈风扇和旧接口混合映射。

提供基础开关、灯具亮度与色温、设备支持的 RGB、软件渐变与连续控制、窗帘位置与停止、风扇调速与摇头、空调模式与温度及风速控制、浴霸暖风与两档吹风／换气、只读测量与状态、可选整机电量、主动通知、断线恢复及持久化身份、名称和配对。风扇普通风速可使用有效范围、步长或有序离散挡位，Matter 百分比映射到实际可达挡位，不代表原生连续调速。`dmaker` 的既有策略在自然风下显示记忆的直吹设定，非零调速会切回直吹；一般风扇不要求直吹模式。更多能力边界见[已知限制](docs/known-limitations.md)。

浴霸 `yeelink.bhf_light.v13` 以既有 `light:2` 保留照明，提供仅制热暖风及独立的吹风和换气。吹风和换气低挡分别使用选定路径的云端 Action 或直连 `set_bh_mode`，高挡和独立开关使用各自真实布尔属性；共享 `get_prop` 读组由直连或云端单独取得，供两路挡位和内置温度共同使用。详细操作与诊断见[运行指南](docs/running.md#浴霸)。

空调按完整能力契约识别，不使用型号白名单：需要制冷、制热、自动、送风和除湿五种模式、唯一整度目标温度，以及自动／低／中／高风速；上下摆风在有效绑定成立时提供。实际可用的模式及温度、风速取值受设备当前控制范围约束。可手动绑定已接入的环境温度功能供空调显示，环境温度不参与控制；独立传感器继续展示。`lumi.acpartner.mcn04` 使用独立内置补丁解释伴侣整包状态和配码控制范围，该补丁不用于 mcn02；其他符合契约的设备可按标准属性反馈接入。

有效原生灯组在 Apple Home 中显示为一盏灯。组成员能唯一定位到灯光功能时，仅隐藏该灯光入口，同机其他控制、测量和状态仍可发布；多个灯光无法确定归属时不任意选择或隐藏，可独立成立的原生组功能仍可用。原生能力优先使用组接口；缺少 RGB 时，原生组需已具备开关、亮度和色温，且已确认成员均具备适配后的 RGB 契约，才能从成员功能派生 RGB 并构成扩展彩灯，不要求成员型号相同。派生 RGB 只向发送时已确认开启的成员调色，被跳过的成员不会在开灯后补发；一个成员受理不保证其他成员完成，状态以实际反馈为准。

日常控制使用 Apple Home。终端用 `status` 查看网桥概览，`list --issues` 找出异常设备，`list -e` 查看功能标识和读数，`show DEVICE -v` 查看识别、发布、通信路径与命令反馈。可用名称或 DID 定位设备，用 `on`、`off` 核对开关。只有一个适用功能时可省略功能名或标识。无线模式下的继电器也会直接通断负载。用 `relay map` 调整回路在 Home 中的类型，用 `sensor bind` 为指定空调绑定温度来源。详见[日常操作](docs/running.md#日常操作)。

中国大陆服务区的米家会话、HA OAuth、客户端证书与设备直连凭据独立维护。已准备账号可以先运行空网桥，再等待设备接入。云端可能仍依赖物理网关。

MiGate 在数据目录保存型号、实例 URN 与完整原始 MIoT 描述，以及已提交配置、身份和灯组关系；有效描述暂时没有可发布功能时也会保留，但不创建运行实例，可用 `list` 或 `show DID -v` 查看识别原因。每次启动会用当前内置规则和补丁重新识别缓存并重新派生灯组，在对外服务前尝试应用结果；正常缓存重算无需访问描述服务。缓存识别失败时，该设备保留上次完整描述与有效配置并显示原因，其他设备仍可更新；取得新描述或下次启动时再识别，不定时重试相同输入。结果等价时不增加配置版本，不影响适配策略的纯元数据变化不重建订阅或重启 Matter 服务，实际绑定、适配策略或发布形状变化按需更新。

运行时米家目录中的型号或实例 URN 变化后，MiGate 获取匹配的完整描述并重新识别；新版描述按兼容扩展处理，假设已有功能、属性及其标识保持稳定。描述获取失败或无效、配置保存失败时保留上次完整的配置、绑定、策略、组关系和订阅，显示原因并继续重试。已确认的设备移除与访问撤销仍生效，不会因缓存恢复；同一型号与 URN 下的静默修改不会主动检查，固件号变化本身也不触发获取。

墙壁开关的每条直控回路独立发布，可映射为普通开关或仅通断的灯；其他可发布物理设备使用一个父端点和各可见功能的独立子端点，单功能设备也采用相同布局；有效电量由父端点共享。新增功能只分配新端点，已有功能的身份和端点保持不变。插座映射为 On/Off Plug-in Unit（`0x010A`，revision 3），窗帘映射为 Window Covering（`0x0202`，revision 6），风扇映射为 Fan（`0x002B`，revision 4），空调在同一子端点依次声明 Thermostat（`0x0301`，revision 6）和 Fan（`0x002B`，revision 4），提供温控和风速控制，自动风的当前风速数字采用显示占位（详见已知限制）；灯光按能力采用 On/Off Light（`0x0100`）、Dimmable Light（`0x0101`）、Color Temperature Light（`0x010C`）或 Extended Color Light（`0x010D`），彩灯提供 CT + XY + HS（色相／饱和度）。仅制热暖风映射为 Thermostat（`0x0301`，revision 6，仅 Off/Heat）；两路浴霸风扇分别为 Fan（`0x002B`，revision 4，SpeedMax 2）。测量和状态分别映射为 Temperature Sensor（`0x0302`）、Humidity Sensor（`0x0307`）、Air Quality Sensor（`0x002C`，提供 ppm 浓度，空气质量等级保持 Unknown）、Light Sensor（`0x0106`）、Contact Sensor（`0x0015`）或 Occupancy Sensor（`0x0107`）；共享电量使用 Power Source（`0x0011`）。OnOff/Level Lighting、场景与启动策略仍有标准必需项缺口，Level 保持 revision 6，与 Matter 1.6 的 revision 7 有差异；完整列表见[已知限制](docs/known-limitations.md)。Apple Home 的具体入口与显示受客户端限制，不声称已通过 Matter 认证。

## 启动与首配

安装 [Rust 1.96 和平台依赖](docs/running.md#构建)。在网桥主机上以同一普通用户打开两个终端，均进入仓库根目录。终端一构建并启动网桥，保持运行。

```sh
cargo build --locked --release
./target/release/migate run
```

终端二连接网桥。

```sh
./target/release/migate
```

在 `migate>` 下输入 `auth login`，用米家 App 扫码授权。用 `status` 确认 Matter 就绪后输入 `pairing`，按[配对指南](docs/running.md#添加到-apple-home)添加到 Apple Home。用 `exit` 退出客户端，网桥继续运行。

直接运行构建产物默认使用 `~/.migate/`，通过仓库 Cargo 配置运行默认使用仓库内的 `.migate/`。自定义部署时，服务和每个客户端都要将 `MIGATE_DATA_DIR` 设为同一绝对路径。切换到系统服务前在终端一按 Ctrl-C 停止网桥，沿用同一用户和数据目录。[Linux 安装与启停](docs/running.md#linux-开机自启) · [macOS 安装与启停](docs/running.md#macos-开机自启)

服务已运行时，在本机或通过 SSH 登录网桥主机后直接用 `migate` 进入会话，也可用 `migate status` 执行单次查询。用 `migate help` 查看分组帮助，`migate help sensor bind` 查看指定命令的参数和示例。[连接运行中的网桥](docs/running.md#连接运行中的网桥)

## 相关文档

- [运行与 Apple Home 配对指南](docs/running.md)
- [已知限制与恢复经验](docs/known-limitations.md)
- [命令行与网桥管理层方案](docs/specs/2026-12-14-cli-and-bridge-management/spec.md)
- [起步方案](docs/specs/2026-09-08-virtual-light-bootstrap/spec.md)
- [统一小米登录与设备云端访问方案](docs/specs/2026-11-04-unified-xiaomi-cloud-access/spec.md)
- [最小设备模型方案](docs/specs/2026-10-03-minimal-device-model/spec.md)
- [多设备与生命周期方案](docs/specs/2026-10-04-multi-device-channel-bridge/spec.md)
- [云端接入与统一选路方案](docs/specs/2026-10-06-cloud-access-routing/spec.md)
- [单灯照明方案](docs/specs/2026-10-08-single-light-control/spec.md)
- [原生灯组与能力修复方案](docs/specs/2026-10-10-native-light-groups-and-capability-repair/spec.md)
- [结构整理方案](docs/specs/2026-10-19-architecture-restructuring/spec.md)
- [独立环境测量、CO₂ 与照度方案](docs/specs/2026-10-24-independent-measurements/spec.md)
- [门窗、运动与人体存在方案](docs/specs/2026-10-26-state-sensors/spec.md)
- [窗帘控制与状态同步方案](docs/specs/2026-10-28-curtain-control/spec.md)
- [风扇控制与状态同步方案](docs/specs/2026-10-29-fan-control/spec.md)
- [设备功能组合与内置适配补丁方案](docs/specs/2026-10-29-device-capability-composition/spec.md)
- [空调控制与状态同步方案](docs/specs/2026-10-30-air-conditioner-control/spec.md)
- [IP 局域网直连与旧 miIO 适配方案](docs/specs/2026-11-01-ip-lan-and-legacy-miio/spec.md)
- [SQLite 存储结构与 Diesel 迁移](docs/specs/2026-12-09-diesel-storage/spec.md)

每次 `auth login` 使用新的米家二维码完成登录，并自动完成 HA OAuth 授权：米家会话用于设备云端 HTTP，HA OAuth 指小米账号对官方 `Xiaomi Home (Home Assistant Integration)` 应用的授权，用于云端 MQTT 和中枢客户端证书，无需运行 Home Assistant。认证协议参考[小米官方 Home Assistant 集成](https://github.com/XiaoMi/ha_xiaomi_home)，使用该集成的 OAuth 应用配置。MiGate 是个人爱好项目，该授权归属于 HA 应用，不代表小米为 MiGate 提供独立授权或官方支持。参考来源与使用前提见[米家认证方案](docs/specs/2026-09-11-xiaomi-authentication/spec.md#认证方案与云端依赖)；注明来源不会扩大[上游许可证](https://github.com/XiaoMi/ha_xiaomi_home/blob/main/LICENSE.md)的授权范围。

后续继续覆盖开关、插座和其他传感器类别，仅暴露可自然映射为标准 Matter 能力的功能。

## 代码组织

`mod.rs` 声明子模块并导出公共接口，具体实现按职责命名。模块内部实现保持私有，必要的共享成员仅对所在模块开放。

| 目录 | 职责 |
| --- | --- |
| `src/cli/` | 命令解析、帮助、交互输入与终端展示。 |
| `src/management/` | 本机管理协议、网桥与设备查询、控制和配置。 |
| `src/device/` | 有效逻辑模型、状态与通知、每个功能的命令顺序、动作与回执生命周期。 |
| `src/configuration/` | 纯配置计划、身份与端点分配、配置比较及已提交群组规则的派生。 |
| `src/app/` | 应用组装、生效配置、事务提交与激活、来源和 Matter 的运行生命周期。 |
| `src/device/lighting/` | 灯光轨迹、时钟、逐帧提交与原始动作进度。 |
| `src/matter/` | 显式发布形状、协议命令规划、单位换算、属性投影、版本与报告、配对。 |
| `src/storage/` | 通过共享的 Diesel 连接保存网桥身份、设备接入与配置、账号和直连凭据，按键读写 Matter 协议字节。 |
| `src/xiaomi/auth/` | 米家扫码登录、HA OAuth 授权衔接、凭据恢复与分项状态报告。 |
| `src/xiaomi/mijia/` | 米家会话、设备 HTTP 签名与传输、设备目录、属性、Action 和旧 miIO RPC 接口及解析。 |
| `src/xiaomi/cloud/` | HA OAuth、证书接口、云端 MQTT 通知与独立的原始 MIoT 描述加载。 |
| `src/xiaomi/capability/`、`src/xiaomi/catalog/` | MIoT 能力解析与当前本地家庭的设备描述加载。 |
| `src/xiaomi/discovery/` | mDNS 浏览、公告解析与合并、网关路由选择。 |
| `src/xiaomi/lan/` | IP 直连握手、加密通信、发现及请求关联。 |
| `src/xiaomi/central/session/` | 中枢握手、传输驱动、MQTT 处理、请求分派与业务响应。 |
| `src/xiaomi/mqtt/` | 两套驱动共用的帧、握手、发送进度、保活和入站 QoS2 机制。 |
| `src/xiaomi/adapter/` | 最新来源事实、不可变原生运行对象、路径与订阅、已提交群组的控制和反馈。 |

模块测试及辅助代码放在所属模块的 `tests/` 目录；公开接口、存储和进程集成测试位于根目录 `tests/`。

## 开发检查

```sh
cargo fmt --check
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
```

`cargo test` 使用临时目录、可控协议对端与可推进时钟，复用生产的设备与运行组装入口，覆盖中枢、直连和云端选路、灯具量化与接管、Matter 命令、属性、订阅及退出和重启。进程回归使用系统分配端口检查多个实例，实际解析 macOS Bonjour 或 Linux Avahi 发布的 Matter 服务并核对监听端口。普通检查不访问个人账号、真实中枢或设备。

Linux 进程测试需要运行中的系统 D-Bus 和 Avahi，并使用 `dbus-daemon` 启动隔离总线来验证 Avahi 不可用时的行为。安装依赖见[运行指南](docs/running.md#构建)。
