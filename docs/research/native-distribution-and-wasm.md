# @amamo/mdx 的原生分发与 WebAssembly 可行性研究

> 研究对象：`/Users/jikkai/Development/amamo/mdx`（`@amamo/mdx` v1.0.0）。
> 核实日期：**2026-12-08**。本文所有仓库事实均来自当次工作区内的文件（见各节引用）；外部事实均给出可追溯的官方/一手来源链接。
> 版本基线（读自仓库）：`napi` 3.17.0 + `napi-derive` 3.8.0，Cargo feature `napi8`（即 Node-API level 8），`@napi-rs/cli` 3.11.1，`rust-toolchain` 1.97.1，`engines.node >= 20.19`。
> 说明：本文按当前工作区内容描述；原生绑定加载器已内联到 `src/native.ts`，仓库中不再有手写的 `native.cjs`。

---

## 结论摘要 (TL;DR)

1. **是的，原生二进制必须按平台各构建一份。** Node-API 保证的是"同一平台上一份二进制可跨 Node 大版本加载"，它明确**不覆盖**操作系统、CPU 架构、libc、C++ 运行时和最低部署目标（[nodejs.org: n-api](https://nodejs.org/api/n-api.html)、[napi.rs: Support and compatibility](https://napi.rs/docs/more/support-compatibility)）。7 个 target 对应 7 种 (OS, CPU, ABI) 组合，不是配置冗余。
2. **交叉编译可以减少 runner，但不能取消"在目标环境里加载一次"的验证。** Linux glibc 可用 `--use-napi-cross`（glibc 2.17 下限），musl 与 Windows MSVC 可分别用 `cargo-zigbuild` / `cargo-xwin` 从 Linux 构建（[napi.rs: Cross build](https://napi.rs/docs/cross-build)）；但 macOS 上依赖 Apple framework 的 crate 仍需真实 macOS SDK，且交叉产物无法在构建机上 `require()` 冒烟测试（[napi.rs: Cross build](https://napi.rs/docs/cross-build)）。
3. **一份二进制不可能在所有 OS/架构上直接执行。** 目标文件格式（ELF / Mach-O / PE）、系统调用接口、libc 都不同；跨架构/跨 OS 运行必须依赖运行时模拟或兼容层（如 Rosetta 2、qemu-user），那是"模拟"，不是"二进制可移植"（本条为常识性结论，Apple/微软侧的文档未逐条抓取，标注 **unverified**）。
4. **WASM 是唯一能"一份产物 + 多个宿主"的路径，但代价是把平台适配从"编译期"搬到了"宿主运行时"。** 需要宿主实现 WASI 或 Node-API 仿真：Node 的 `node:wasi` 目前**只有 `preview1`（且 `unstable`），处于 Stability 1 实验状态**（[nodejs.org: wasi](https://nodejs.org/api/wasi.html)）；WASI 标准本身已推进到 0.2/0.3，但 0.1（preview1）被标为 Legacy（[wasi.dev: Releases](https://wasi.dev/releases)）。线程要用 `wasm32-wasip1-threads` + `SharedArrayBuffer` + Worker，浏览器还要求 cross-origin isolation（[napi.rs: WebAssembly and WASI](https://napi.rs/docs/concepts/webassembly)、[emnapi README](https://github.com/toyobayashi/emnapi)）。
5. **napi-rs 确实支持 WASI，且支持"native 失败后回退 WASI"**（`wasm32-wasip1-threads` 是当前默认目标），但官方明确写着"WASI 构建不等价于原生插件"，需作为独立发布目标测试（[napi.rs: WebAssembly and WASI](https://napi.rs/docs/concepts/webassembly)）。
6. **对本仓库，WASM 目前是"可选的兜底"，不是"7 目标矩阵的替代品"。** 因为：本包用 `--no-js` 自写 loader（[package.json](../../package.json)、[src/native.ts](../../src/native.ts)），napi-rs 的 native→WASI 回退逻辑在它**不生成**的 `index.js` 里；`zstd` 是 C 实现（需要 `wasm` feature 或 wasi-sdk）；`swc_core`/`ratex-*` 的 WASI 可构建性未验证；产物体量本来就大（本机 dev 构建的 `index.darwin-arm64.node` 为 46,519,528 字节）。
   **推荐：保留 7 目标预编译矩阵（把 runner 从 5 个压到 2 个 + 目标 OS 冒烟测试），macOS universal 不做，WASM 作为 Phase 2 的显式 fallback，纯 JS 回退不做。**

---

## 1. 为什么必须按平台编译

### 1.1 目标平台是 (OS, CPU, ABI) 三元组，不是"操作系统"

Rust 用 target triple 表达目标，每个 triple 对应一套独立的标准库、链接器和 ABI；`wasm32-wasip1` 的文档就明确说该目标是"cross-compiled"的独立目标（[rustc book: wasm32-wasip1](https://doc.rust-lang.org/nightly/rustc/platform-support/wasm32-wasip1.html)）。本仓库正是按 triple 组织构建矩阵（[package.json](../../package.json) 的 `napi.targets`）：

| Rust target                  | 平台包                        | 运行时            |
| ---------------------------- | ----------------------------- | ----------------- |
| `aarch64-apple-darwin`       | `@amamo/mdx-darwin-arm64`     | macOS arm64       |
| `x86_64-apple-darwin`        | `@amamo/mdx-darwin-x64`       | macOS x64         |
| `aarch64-unknown-linux-gnu`  | `@amamo/mdx-linux-arm64-gnu`  | Linux arm64 glibc |
| `x86_64-unknown-linux-gnu`   | `@amamo/mdx-linux-x64-gnu`    | Linux x64 glibc   |
| `aarch64-unknown-linux-musl` | `@amamo/mdx-linux-arm64-musl` | Linux arm64 musl  |
| `x86_64-unknown-linux-musl`  | `@amamo/mdx-linux-x64-musl`   | Linux x64 musl    |
| `x86_64-pc-windows-msvc`     | `@amamo/mdx-win32-x64-msvc`   | Windows x64       |

（来源：[package.json](../../package.json)、`npm/*/package.json`；与 [native-targets 文档](../../apps/docs/docs/native-targets.mdx) 一致。）

### 1.2 Node-API 保证的是"跨 Node 版本"，不是"跨平台"

Node 官方对 Node-API 的表述是：它"will be Application Binary Interface (ABI) stable across versions of Node.js"，目的是让插件"compiled for one major version to run on later major versions of Node.js without recompilation"（[nodejs.org: n-api](https://nodejs.org/api/n-api.html)）。注意这句话的主语是 **Node.js 的版本**。

同一页面还单列了 "Implications of ABI stability"，说明该保证**不覆盖** `node.h` / `uv.h` / `v8.h` 等接口（[nodejs.org: n-api](https://nodejs.org/api/n-api.html)）。napi-rs 官方则把边界写得更直白：

> Node-API provides ABI stability across Node.js versions. … That guarantee does not cover: … **Operating-system, CPU, libc, C++ runtime, or minimum deployment-target compatibility.**

（[napi.rs: Support and compatibility](https://napi.rs/docs/more/support-compatibility)）

因此"Node-API 让插件免编译"只在**同一 (OS, CPU, ABI) 前提内**成立。本仓库用 `napi8`：（[Cargo.toml](../../Cargo.toml)）→ Node-API level 8，官方矩阵显示 level 8 自 Node v16.0.0 起支持（[nodejs.org: n-api version matrix](https://nodejs.org/api/n-api.html#node-api-version-matrix)），这也是为什么它只需要"每个平台一份"而不是"每个 Node 版本一份"。

### 1.3 Linux：glibc 与 musl 是两种不兼容的 libc

`*-unknown-linux-gnu` 动态链接 glibc，**在哪个发行版上编译就继承哪个 glibc 作为下限**，在旧发行版上会直接报 `GLIBC_2.38 not found`；`--use-napi-cross` 把下限固定到 glibc 2.17，`-x`（zig）则是 zig 的默认值（0.12–0.14 为 2.28）（[napi.rs: Cross build](https://napi.rs/docs/cross-build)）。musl（Alpine 等）是另一套 libc 与 ABI，napi-rs 对 musl 目标会自动追加 `-C target-feature=-crt-static`（[napi.rs: Build](https://napi.rs/docs/cli/build)）。

本仓库在**运行期**做 libc 探测，而不是信任安装期约束：

```js
const libc = report?.header?.glibcVersionRuntime ? 'gnu' : 'musl'
```

（[src/native.ts](../../src/native.ts)，用 `process.report.getReport()` 判断）这与 npm 平台包的 `os` / `cpu` / `libc` 字段形成双保险；napi-rs 也说明包管理器正是靠这些字段避免装错二进制（[napi.rs: Getting started](https://napi.rs/docs/introduction/getting-started)，字段语义见 [npm: package.json](https://docs.npmjs.com/cli/v11/configuring-npm/package-json)）。

### 1.4 macOS：两种 CPU 架构，universal binary 只是"打包方式"

`x86_64-apple-darwin` 与 `aarch64-apple-darwin` 是两个独立 target；`napi universalize` 用 `lipo` 把它们合并成**一个** universal 文件，且"currently runs on macOS only"，前置条件是两条架构的二进制都已构建完成（[napi.rs: Universalize](https://napi.rs/docs/cli/universalize)）。

关键点：universal binary 减少的是**产物个数/分发入口**，不是**编译工作量**——两架构仍要各编译一次。它也不会让 macOS 的二进制在 Linux 上跑。

### 1.5 Windows：MSVC ABI 与 PE 格式

`x86_64-pc-windows-msvc` 依赖 Microsoft CRT 与 Windows SDK；从非 Windows 主机构建需走 `cargo-xwin`，它"downloads the Microsoft CRT and Windows SDK itself (the Microsoft license applies)"，并要求本机有 `clang`（[napi.rs: Cross build](https://napi.rs/docs/cross-build)）。napi-rs 还明确 `*-pc-windows-gnu` 属于另一套 ABI，且"there are still no official Node.js windows-gnu builds"，一般应选 MSVC（[napi.rs: Cross build](https://napi.rs/docs/cross-build)）。

### 1.6 一份二进制跑遍所有平台？只有运行时模拟层能做到

综合 1.2–1.5：`.node` 是**原生共享库**（ELF `so` / Mach-O `dylib` / PE `dll` 形态），加载时由 OS 的动态链接器解析符号。跨 OS 或跨 ISA 直接加载在原理上不成立，必须有模拟/兼容层（Rosetta 2、qemu-user、WSL1 等）。**该"必须有模拟层"的论断在本文中标注为 unverified 的常识性结论**——Apple/微软未提供可抓取的、可直接引用的一段正文（Apple 的 universal binary 文档页为客户端渲染，抓取只得到标题）。

一个可引用的间接证据是 napi-rs 的做法本身：它给出的是"one optional package per platform"的分发模型，并让 loader 在平台不匹配时抛错（[napi.rs: Getting started](https://napi.rs/docs/introduction/getting-started)）；本仓库同样在无匹配目标时抛 `AMAMO_NATIVE_UNSUPPORTED`（[src/native.ts](../../src/native.ts)）。

### 1.7 交叉编译能替代多少"每个 OS 一台 runner"

napi-rs 的交叉编译决策矩阵（摘录，[napi.rs: Cross build](https://napi.rs/docs/cross-build)）：

| 目标                                             | 官方生成的 CI 参考做法               | 从 Linux x64/arm64                                     | 从 macOS                      |
| ------------------------------------------------ | ------------------------------------ | ------------------------------------------------------ | ----------------------------- |
| `x86_64-apple-darwin` / `aarch64-apple-darwin`   | `macos-latest`，无 flag              | `-x`（**仅纯 Rust**，链接 Apple framework 需真实 SDK） | 无 flag                       |
| `x86_64-pc-windows-msvc`                         | `windows-latest`，无 flag            | `-x`（cargo-xwin，需 clang + MS 许可）                 | `-x`                          |
| `x86_64-unknown-linux-gnu` / `aarch64-...-gnu`   | `ubuntu-latest` + `--use-napi-cross` | `--use-napi-cross`（glibc 2.17）                       | `-x`（glibc 下限变 zig 默认） |
| `x86_64-unknown-linux-musl` / `aarch64-...-musl` | `ubuntu-latest` + `-x` + zig         | `-x` + zig                                             | `-x` + zig                    |
| `wasm32-wasip1-threads`                          | `ubuntu-latest`，无 flag             | 无 flag                                                | 无 flag                       |

**可以省掉的**：为 macOS x64 单独准备 Intel runner（在 arm64 mac 上 `rustup target add` 后直接编，官方 CI 就是 `macos-latest` 同时出两架构）；Windows/musl 的独立 runner（改由 zig/xwin 交叉）。

**仍然省不掉的**：

- **Apple framework 依赖**：zig 只能编纯 Rust crate，凡是链接 Apple framework 的依赖必须用真实 macOS SDK，官方建议"prefer a macOS runner"（[napi.rs: Cross build](https://napi.rs/docs/cross-build)）。
- **加载验证**：交叉产物无法在构建机上 `require()`。本仓库现在是"构建即加载"验证（[release.yml](../../.github/workflows/release.yml) 里 `node -e "require('./index.<platform>.node')"`，musl 走 `node:20-alpine` 容器），一旦把 Windows 构建挪到 Linux，这一步就只能在 Windows runner 上做。
- **glibc 下限的选择**：`--use-napi-cross`（2.17）与 `-x`（zig 默认 2.28）语义不同，是产品决策而非纯 CI 决策（[napi.rs: Cross build](https://napi.rs/docs/cross-build)）。
- **三个 cross flag 都还是 experimental**：官方标注"All three are experimental: behavior may change between minor releases"（[napi.rs: Build](https://napi.rs/docs/cli/build)）。

---

## 2. WASM 能跨平台到什么程度

### 2.1 一份 `.wasm` 跨 OS/CPU 的前提条件

WebAssembly 字节码本身与 OS/CPU 无关，但"能跑"取决于**宿主提供了什么 import**。Rust 的 WASI 目标把 OS 能力收敛到 WASI syscall；`wasm32-wasip1` 的文档明确：目标**包含 std**，但"spawning a thread will always return an error … spawning a process will always return an error"，而"opening a file … will be implemented by calling WASI-defined APIs"（[rustc book: wasm32-wasip1](https://doc.rust-lang.org/nightly/rustc/platform-support/wasm32-wasip1.html)）。

最保守的 `wasm32-unknown-unknown` 则"import any functions from the host for the standard library"为零：`std::fs` 永远返回错误、`std::thread::spawn` 会 panic，且"there is no means by which this can be overridden"（[rustc book: wasm32-unknown-unknown](https://doc.rust-lang.org/nightly/rustc/platform-support/wasm32-unknown-unknown.html)）。

所以要一份产物通吃，至少要满足：

1. 不直接依赖非 WASI 的 OS API（本仓库的 `std::fs` 可通过 WASI 满足）；
2. 依赖树里的 **C/C++ 代码**能用 wasi-sdk 编译（napi-rs：`WASI_SDK_PATH` 仅在"C/C++ code in the dependency tree requires a WASI C toolchain"时才需要，[napi.rs: WebAssembly and WASI](https://napi.rs/docs/concepts/webassembly)）；
3. 线程要么不用，要么宿主实现 `wasi-threads`（见 2.4）。

### 2.2 宿主支持之一：Node 的 `node:wasi`

Node 官方文档（v26.14.0）的三个硬事实：

- **`Stability: 1` — Experimental**，并且明确"**does not currently provide the comprehensive file system security properties** provided by some WASI runtimes … do not rely on it to run untrusted code"（[nodejs.org: wasi](https://nodejs.org/api/wasi.html)）。
- **只支持 `preview1`（和 `unstable`）**：`version` 选项"Currently the only supported versions are `unstable` and `preview1`。This option is mandatory."（同上）——**没有 preview2/0.2，也没有 0.3**。
- **文件系统靠 preopens 白名单**：`preopens` 的 key 是 wasm 侧虚拟路径，value 是宿主真实路径（同上）。napi-rs 生成的 Node WASI loader 直接**preopen 宿主根目录**，因此它明确警告"Treat the WASI addon as trusted native application code, not as a security sandbox"（[napi.rs: WebAssembly and WASI](https://napi.rs/docs/concepts/webassembly)）。

关于线程：Node 的 `node:wasi` 文档没有列出任何线程创建 API；v24.4.0 才加入 `finalizeBindings()`，用途是"when the WASI module is instantiated in child threads for sharing the memory across threads"（[nodejs.org: wasi](https://nodejs.org/api/wasi.html)）。对比 v20 文档，`finalizeBindings` 尚不存在（[nodejs.org: wasi v20](https://nodejs.org/docs/latest-v20.x/api/wasi.html)）——**即 Node 20 上连"多线程共享内存"这一步的官方钩子都没有**。WASI preview1 规范本身不含线程创建 syscall，线程是独立提案（见 2.4）。

### 2.3 WASI 版本格局与 Rust 目标

WASI 官方现在把版本讲得很清楚：0.1 / 0.2 / 0.3 三个里程碑，**0.3「Stable, current」**，0.2「Stable, superseded」，**0.1「Legacy」**；并且"Modules can use APIs from WASI 0.1"、0.2+ 需要 Component Model（[wasi.dev: Releases](https://wasi.dev/releases)）。

Rust 侧对应：

| Rust target              | Tier | 状态                                                                                                                                                                                                                             |
| ------------------------ | ---- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `wasm32-wasip1`          | 2    | "intended for historical compatibility with WASIp1"，API "no longer receiving any maintenance"；线程/进程 spawn 永远报错（[rustc book](https://doc.rust-lang.org/nightly/rustc/platform-support/wasm32-wasip1.html)）            |
| `wasm32-wasip1-threads`  | 2    | "a new and still (as of July 2023) an experimental target"；**要求宿主实现 `wasi-threads` 提案**；Rust 项目自身不为它跑测试（[rustc book](https://doc.rust-lang.org/nightly/rustc/platform-support/wasm32-wasip1-threads.html)） |
| `wasm32-unknown-unknown` | 2    | 无 OS 能力，`std::fs` 永远失败（[rustc book](https://doc.rust-lang.org/nightly/rustc/platform-support/wasm32-unknown-unknown.html)）                                                                                             |

而 `wasi-threads` 提案本身已被官方标注为**legacy**：未来线程工作转向 `shared-everything-threads`，"this proposal can eventually be removed"，当前仍停在 **Phase 1**（[WebAssembly/wasi-threads](https://github.com/WebAssembly/wasi-threads)）。

**这就是"WASM 跨平台"的真实成本**：字节码确实跨平台，但你依赖的线程原语正在换轨，而 Node 只实现了 legacy 那一侧的 preview1。

### 2.4 线程 / `SharedArrayBuffer` / 浏览器隔离

napi-rs 对 `wasm32-wasip1-threads` 的描述："The threads target uses shared WebAssembly memory, `SharedArrayBuffer`, workers, and atomics. Browsers expose `SharedArrayBuffer` only in a cross-origin-isolated page"（[napi.rs: WebAssembly and WASI](https://napi.rs/docs/concepts/webassembly)）。emnapi 给出了具体响应头：

```
Cross-Origin-Embedder-Policy: require-corp
Cross-Origin-Opener-Policy: same-origin
```

（[emnapi README](https://github.com/toyobayashi/emnapi)）

浏览器还有一条硬限制：emnapi 的 `waitThreadStart` 选项说明"**It will throw error if emnapi runs in browser main thread** since browser disallow blocking the main thread (`Atomics.wait`)"（[emnapi README](https://github.com/toyobayashi/emnapi)）。换言之，"同步 API"在浏览器主线程上是不被允许的，必须挪进 Worker。

Node 侧宽松得多：`SharedArrayBuffer` 不需要特殊隔离，napi-rs 的 Node WASI loader 会"reuses and unreferences worker threads so idle workers do not keep Node alive"，并用 `NAPI_RS_ASYNC_WORK_POOL_SIZE` → `UV_THREADPOOL_SIZE` → `4` 的优先级确定线程池大小（[napi.rs: WebAssembly and WASI](https://napi.rs/docs/concepts/webassembly)）。

### 2.5 Node-API 仿真：emnapi 与 `@napi-rs/wasm-runtime`

要在 WASM 里运行一个 Node-API 插件，需要一个 Node-API 的 wasm 实现。emnapi 自述为"Node-API implementation for Emscripten, wasi-sdk and clang with wasm support"，目标是"Help users port their or existing Node-API native addons to wasm with code change as less as possible"，并且"also powers the WebAssembly feature for napi-rs"（[emnapi README](https://github.com/toyobayashi/emnapi)）。

napi-rs 的运行时胶水是 `@napi-rs/wasm-runtime`，其主入口提供：`WASI`（preview1 实现，可插拔 fs 与 preopens）、`instantiateNapiModuleSync`（**同步**实例化并绑定 napi 导出）、`MessageHandler`/`createOnMessage`/`createFsProxy`（emnapi 线程用的 worker/fs 代理）、`emnapiAsyncWorkPlugin`/`emnapiTSFNPlugin`（在 WASM 上支撑 `AsyncTask` 与 `ThreadsafeFunction`）（[napi.rs: WebAssembly and WASI](https://napi.rs/docs/concepts/webassembly)，包本体见 [@napi-rs/wasm-runtime](https://www.npmjs.com/package/@napi-rs/wasm-runtime)）。

工具链要求（如果自己从 C 侧接）：Node.js ≥ 22.12.0、wasi-sdk ≥ 26 或 Emscripten ≥ 4.1.7、链接参数需 `-matomics -mbulk-memory -Wl,--shared-memory`（[emnapi README](https://github.com/toyobayashi/emnapi)）。

### 2.6 napi-rs 的 WASI 支持现状（关键结论）

- **支持的默认目标是 `wasm32-wasip1-threads`**；"Lower-level `wasm32-unknown-unknown` and non-threaded WASI targets require you to adapt threading and dependencies yourself and are not generated by this workflow."（[napi.rs: WebAssembly and WASI](https://napi.rs/docs/concepts/webassembly)）
- 构建只需 `napi build --platform --release --target wasm32-wasip1-threads`，**无需 cross flag**（同上；[napi.rs: Cross build](https://napi.rs/docs/cross-build) 决策矩阵同样标注"no flag"）。
- 产物是一组文件，不只是 `.wasm`：`<name>.wasm32-wasi.wasm`、`<name>.wasi.cjs`、`<name>.wasi-browser.js`、`wasi-worker.mjs`、`wasi-worker-browser.mjs`、`browser.js`，且"Keep each loader with its worker and WASM files"（同上）。
- **回退顺序**：`index.js` 先试 native，失败再试本地 `*.wasi.cjs`，再试 `@scope/pkg-wasm32-wasi` 包；可用 `NAPI_RS_FORCE_WASI=error` 在测试里强制走 WASI（同上）。注意：**这段逻辑在 CLI 生成的 `index.js` 中**，本仓库用 `--no-js` 关掉了它（[package.json](../../package.json)）。
- 官方警告："A WASI build is not automatically equivalent to a native addon … Test the WASI artifact as a separate release target."（同上）
- 官方支持矩阵里，Node WASI fallback 被列为"exercised by the source and generated template workflows"，但 **Bun/Deno 的 WASI 有已知兼容缺口**（[napi-rs#2965](https://github.com/napi-rs/napi-rs/issues/2965)），不可当作通用支持（[napi.rs: Support and compatibility](https://napi.rs/docs/more/support-compatibility)）。

### 2.7 浏览器 vs Node 的差异

| 维度      | Node（`node:wasi` + `@napi-rs/wasm-runtime`）                                        | 浏览器（同套 loader 的 browser 版）                                                                            |
| --------- | ------------------------------------------------------------------------------------ | -------------------------------------------------------------------------------------------------------------- |
| WASI 版本 | preview1（Stability 1）（[nodejs.org](https://nodejs.org/api/wasi.html)）            | 由 `@napi-rs/wasm-runtime` 自带 preview1 实现（[napi.rs](https://napi.rs/docs/concepts/webassembly)）          |
| 文件系统  | preopen 宿主根目录，真实读写（[napi.rs](https://napi.rs/docs/concepts/webassembly)） | 默认 memfs（`@napi-rs/wasm-runtime/fs`），需 `browser.fs: true` 才接入；或自己代理回主线程（同上）             |
| 线程      | `worker_threads` 池，无需隔离头                                                      | 需 COOP/COEP + `SharedArrayBuffer` + Worker（[emnapi](https://github.com/toyobayashi/emnapi)）                 |
| 同步阻塞  | 允许                                                                                 | 主线程禁止 `Atomics.wait`（[emnapi](https://github.com/toyobayashi/emnapi)）                                   |
| 初始化    | 可同步（`instantiateNapiModuleSync`）                                                | 通常异步 `await init()`（`browser.asyncInit` 配置项，见 [napi.rs](https://napi.rs/docs/concepts/webassembly)） |
| 安全模型  | 非沙箱，等同原生代码（[napi.rs](https://napi.rs/docs/concepts/webassembly)）         | 受同源策略/隔离头约束                                                                                          |

对本仓库而言，**浏览器不是目标场景**：loader 是 Node 侧的 `createRequire` + `.node`，被 Vite/Next 构建工具延迟调用（[src/native.ts](../../src/native.ts)、[architecture.md](../CODEMAPS/architecture.md)）。所以"浏览器 WASI"这条收益几乎为零。

### 2.8 真实约束：性能与体积

- **性能**：没有任何针对本仓库的一手基准。WASM 相对 native 的开销取决于边界穿越次数与内存拷贝，需实测。**标注 unverified**。可确定的是本仓库 API 形状对 WASM 相对友好：只有 4 个 N-API 入口，且以**大块 JSON 字符串**为参数（`prepareBatch(configJson, inputsJson)`、`finish(highlightsJson)`），边界穿越次数少（[src/native.ts](../../src/native.ts)、[native/src/lib.rs](../../native/src/lib.rs)）。
- **体积**：本机 dev 构建的 `index.darwin-arm64.node` 为 **46,519,528 字节（约 46.5 MB）**（`ls -la` 实测，2026-12-08）。注意 `build:native` 脚本**没有 `--release`**（[package.json](../../package.json)），所以这是 dev profile；`[profile.release]` 开了 `lto = true`、`strip = "symbols"`（[Cargo.toml](../../Cargo.toml)），release 产物会小得多——**具体数值未测（unverified）**。但即使 release，`swc_core` + `ratex-svg`（`embed-fonts`，内嵌字体）决定了绝对体量不小；WASM 版本还要再叠加 emnapi/runtime 胶水。
- **内存**：napi-rs 通过 `napi.wasm.initialMemory` / `maximumMemory` 暴露 wasm 内存上下限配置（[napi.rs: WebAssembly and WASI](https://napi.rs/docs/concepts/webassembly)）。本包处理整篇文档 + AST + SVG，属于内存敏感型；需要按最大文档规模设上限。

---

## 3. 对本项目的约束分析

### 3.1 现状盘点（读自仓库）

| 事项      | 现状                                                                                                                                                           | 依据                                                                                                                                        |
| --------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------- |
| 平台包    | 7 个，`npm/<platform>/package.json`，各带 `os`/`cpu` 约束（Linux 四个另带 `libc`）                                                                             | [npm/](../../npm)、[package.json](../../package.json)                                                                                       |
| 加载器    | 手写 `src/native.ts`：本地 `.node` → 平台包 → 版本校验 → 报错                                                                                                  | [src/native.ts](../../src/native.ts)                                                                                                        |
| 构建脚本  | `napi build --platform --output-dir . --no-js --dts native.d.ts`（**无 `--release`，且 `--no-js`**）                                                           | [package.json](../../package.json)                                                                                                          |
| N-API 面  | 4 个同步方法：`prepareBatch`/`pruneCache`/`removeCacheEntry`/`renderManifests`，外加 `finish`/`takeMetadataJson`                                               | [src/native.ts](../../src/native.ts)                                                                                                        |
| 异步/线程 | 无 `tokio_rt`、无 AsyncTask/TSFN（`napi` 仅 `napi8`，无 async feature）                                                                                        | [Cargo.toml](../../Cargo.toml)                                                                                                              |
| 文件系统  | 缓存读写、`create_dir_all`、同目录临时文件 + `fs::rename` 原子替换、`read_dir` 清理                                                                            | [native/src/cache.rs](../../native/src/cache.rs)                                                                                            |
| 关键依赖  | `swc_core`（27.0.6，features `common`/`ecma_ast`/`ecma_visit`）、`zstd`（C，`default-features=false`）、`blake3`、`ratex-*`、`jsonschema`、`mdxjs`、`markdown` | [Cargo.toml](../../Cargo.toml)、[Cargo.lock](../../Cargo.lock)                                                                              |
| 明确声明  | "There is no JavaScript or WASI fallback"                                                                                                                      | [README.md](../../README.md)、[native-targets.mdx](../../apps/docs/docs/native-targets.mdx)、[architecture.md](../CODEMAPS/architecture.md) |

### 3.2 构建与验证成本

当前 `release.yml` 用 5 类 runner（`macos-15`、`macos-15-intel`、`ubuntu-24.04`、`ubuntu-24.04-arm`、`windows-2025`）跑 7 个并行 job，每个 job 都做一次真实 `require()` 加载测试，musl 额外用容器验证（[release.yml](../../.github/workflows/release.yml)）。这段 CI 是"正确但昂贵"的形态：7 次全量 Rust 编译（含 `swc_core`，且 `lto = true`）。

实测最近一次成功发布（run [48015112383](https://github.com/jikkai/mdx/actions/runs/48015112383)，2026-12-08，总时长约 14 分钟）：

| Job                                   | 总时长   | 其中 `napi build --release` |
| ------------------------------------- | -------- | --------------------------- |
| `build-native` darwin-arm64           | 415s     | 248s                        |
| `build-native` darwin-x64             | 532s     | 316s                        |
| `build-native` win32-x64-msvc         | 329s     | 211s                        |
| `build-native` linux-\*               | 171–202s | 134–143s                    |
| `publish`（含 `pnpm run check` 143s） | 279s     | —                           |

前两次发布中 darwin-x64 为 637–722s、publish 为 312–333s、总时长 17–18 分钟。结论是：**关键路径 = 最慢的 build job + 串行的 publish 校验**；把 7 个 job 压到 2 个 runner 反而会把两个 macOS 构建串行化（约 250s + 316s），墙钟时间更差。因此优化方向不是"减少 runner"，而是：

- **保留 7 个并行 job**，让每个 target 仍由能直接 `require()` 的原生 runner 构建和冒烟；
- **不把跨 tag 缓存当方案**：GitHub Actions 缓存按 ref 隔离，tag 之间不可共享（[GitHub Docs](https://docs.github.com/en/actions/reference/workflows-and-actions/dependency-caching#restrictions-for-accessing-a-cache)）。定时预热会持续消耗 CI；手动预热只是把同样的编译挪到另一次运行，总时间叠加、不减少总工作量，因此不做缓存预热。
- **让 build job 免安装**：改为 `pnpm --package=@napi-rs/cli@3.11.1 dlx napi build ...`，不再执行 `pnpm install`，省掉安装与 pnpm store 缓存回写（macOS 上 `pnpm install` 加 post-cache 实测约 130–180s）；
- **把 `pnpm run check` 从 publish 拆到独立 job**，与 build-native 并行，直接砍掉 publish 关键路径上的约 143s；
- **publish job 只安装根包依赖**（`pnpm install --filter @amamo/mdx`），避免为 `apps/docs` 的 pagefind 等多平台二进制付出安装与缓存回写成本。

交叉编译本身已验证可行（在 arm64 macOS 上 `--target x86_64-apple-darwin` 可产出 14 MB 的 release `.node`），但 arm64 的 Node 无法加载 x64 插件，必须额外准备 x64 Node/Rosetta 或独立的 Intel 冒烟 job；在 Intel 构建尚未成为不可接受的瓶颈前，保留原生 Intel job 更稳。

### 3.3 WASM 化的五个硬约束

1. **回退逻辑不在我们手里（最大的隐性成本）。** napi-rs 的 native→WASI 回退写在 CLI 生成的 `index.js` 里，本仓库用 `--no-js` 关掉它并在 `src/native.ts` 中自写 loader（[package.json](../../package.json)、[src/native.ts](../../src/native.ts)）。要引入 WASI，必须自己复刻：选 native / 选 wasm、加载 `*.wasi.cjs`、保证 `wasi-worker.mjs` 与 `.wasm` 相对路径不被 `files` 白名单裁掉（当前 `files` 只含 `dist/*`、`native.d.ts` 等，[package.json](../../package.json)）。
2. **`zstd` 是 C 实现。** `zstd` crate 有显式的 `wasm` feature（[docs.rs: zstd features](https://docs.rs/crate/zstd/latest/features)），本仓库用的是 `default-features = false` 且未开 `wasm`（[Cargo.toml](../../Cargo.toml)）；从 `Cargo.lock` 可见 `zstd-sys 2.2.0+zstd.1.6.0`（[Cargo.lock](../../Cargo.lock)）。要么开 `wasm` feature，要么提供 `WASI_SDK_PATH`（[napi.rs: WebAssembly and WASI](https://napi.rs/docs/concepts/webassembly)）。
3. **`swc_core` 的 WASI 可构建性未验证。** 上游确有 wasm 产物（`@swc/wasm-web` 提供浏览器内**同步** `transformSync`，[swc.rs: @swc/wasm](https://swc.rs/docs/usage/wasm)），说明 SWC 能在 wasm 上跑；但那是 SWC 自己的 feature 组合与 `wasm32-unknown-unknown`，与本仓库 `swc_core 27.0.6` + `common`/`ecma_ast`/`ecma_visit` 在 `wasm32-wasip1-threads` 上的组合**不是同一件事**。**unverified，需要一次 spike。**
4. **`ratex-*` 完全未知。** 四个 `ratex-*` crate（`=0.1.16`，其中 `ratex-svg` 开 `embed-fonts`）没有公开的 wasm 支持声明。**unverified**；若它们内部有 `unsafe` 全局状态或自绘字体解析，可能是 WASM 化的阻塞点。
5. **同步 API + 文件系统语义。** 我们的调用是全同步的（[src/native.ts](../../src/native.ts)），这在 Node 的 WASI 下可行（`instantiateNapiModuleSync`，[napi.rs](https://napi.rs/docs/concepts/webassembly)），但**一旦产物是 threads 目标，第一次调用就会拉起 worker 池**（[napi.rs](https://napi.rs/docs/concepts/webassembly)）。另外缓存用"同目录临时文件 + `rename`"实现原子写（[native/src/cache.rs](../../native/src/cache.rs)），WASI preview1 的 `rename` 只在同一 preopen 内有效——napi-rs 的 Node loader 直接 preopen 根目录，所以能工作，但这也意味着**我们必须接受"整个文件系统对被调代码可见"**这一前提（[napi.rs](https://napi.rs/docs/concepts/webassembly)）。

### 3.4 运行环境与版本

- 仓库声明 `engines.node >= 20.19`（[package.json](../../package.json)），而 **Node 20 已于 2026-04-30 EOL**；当前 LTS 为 22 / 24 / 26（[nodejs.org: previous releases](https://nodejs.org/en/about/previous-releases)，精确日期见 [nodejs/Release schedule.json](https://raw.githubusercontent.com/nodejs/Release/main/schedule.json)）。这与 WASI 路线直接相关：`node:wasi` 的 `finalizeBindings()` 是 v24.4.0 才有的（[nodejs.org: wasi](https://nodejs.org/api/wasi.html)），Node 20 完全没有（[nodejs.org: wasi v20](https://nodejs.org/docs/latest-v20.x/api/wasi.html)）。
- napi-rs 当前 CLI 要求 Node `^20.17.0 || ^22.13.0 || >=23.5.0`，并建议 22.13+ / 24+（[napi.rs: Support and compatibility](https://napi.rs/docs/more/support-compatibility)）；其源码 CI 覆盖 Node 22/24/26（同上）。本仓库 release 用 Node 24 构建（[release.yml](../../.github/workflows/release.yml)）。

### 3.5 无法从公开资料确认的部分（unverified 清单）

- `swc_core 27.0.6` 在 `wasm32-wasip1-threads` 上的可构建性与运行行为；
- `ratex-* 0.1.16` 的 wasm 兼容性；
- 本包 WASI 产物的实际体积与相对 native 的性能差；
- Node `node:wasi` 是否实现 `wasi_thread_spawn`（文档未提及；napi-rs/emnapi 走的是 `worker_threads` 而非该 syscall，见 [napi.rs](https://napi.rs/docs/concepts/webassembly) 的 `wasi-worker.mjs` 产物表）；
- "非线程 WASI 目标"能否用现行 napi-rs CLI 生成可用 loader（官方文档只说线程目标由该工作流生成，非线程目标"not generated by this workflow"，[napi.rs](https://napi.rs/docs/concepts/webassembly)）；
- 跨 OS/ISA 必须依赖模拟层这一点的官方正文（见 1.6）。

---

## 4. 方案对比与建议

### 4.1 决策矩阵

评分：✅ 好 / ⚠️ 有代价 / ❌ 不适用。成本按"每发一版"的维护负担估。

| 方案                                            | 构建成本                                           | 覆盖平台                             | 运行性能                          | 产物体积                                  | 主要风险                                                                                                                                                                     | 对本项目                        |
| ----------------------------------------------- | -------------------------------------------------- | ------------------------------------ | --------------------------------- | ----------------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ------------------------------- |
| **A. 保持 7 目标预编译矩阵**（现状）            | ⚠️ 7 次全量编译 / 5 类 runner                      | ✅ 全覆盖（含 musl）                 | ✅ native                         | ✅ 每平台只装 1 份                        | CI 时长与 runner 成本；glibc 下限依赖 runner 镜像                                                                                                                            | ✅ **基线，保留**               |
| **B. 交叉编译，压缩到 2 个 runner**             | ⚠️ 2 台机器出 7 份，但 macOS 两架构会串行          | ✅ 同 A                              | ✅ native                         | ✅ 同 A                                   | 三个 cross flag 均 experimental（[napi.rs](https://napi.rs/docs/cli/build)）；强行合并会让 macOS 两个构建串行；arm64 主机无法直接 `require()` x64 产物，需额外冒烟 job       | ⚠️ **暂不采用**（实测并行更优） |
| **C. macOS universal 二进制**                   | ⚠️ 仍需编两次，多一步 `lipo`                       | ✅ 仅 macOS                          | ✅ native                         | ❌ 双架构合体，单文件约 2×                | `napi universalize` 仅 macOS 可跑（[napi.rs](https://napi.rs/docs/cli/universalize)）；npm 已按 `cpu` 过滤，收益仅限非 npm 场景（Electron/独立分发）                         | ⚠️ 暂不做                       |
| **D. 增加 WASM（`wasm32-wasip1-threads`）兜底** | ⚠️ 多一个构建目标 + emnapi 依赖 + 自写 loader 分支 | ✅ 理论上任意 OS/CPU（有 WASI 宿主） | ⚠️ 未知（unverified）             | ❌ 可能显著更大（含 runtime/worker 胶水） | 3.3 的 5 条约束；Node `node:wasi` 是 Stability 1；threads 目标依赖 legacy `wasi-threads`                                                                                     | ⚠️ **Phase 2，作为 fallback**   |
| **E. 纯 JS 回退**                               | ❌ 等于重写一遍编译器                              | ✅ 全覆盖                            | ❌ 慢一个量级（推断，unverified） | ✅ 小                                     | 行为一致性（23 个扩展、RaTeX SVG、SWC JSX、BLAKE3/Zstd 缓存）几乎不可能对齐；与产品定位（"no runtime MDX compiler shipped to browsers"）冲突（[README.md](../../README.md)） | ❌ **不做**                     |

### 4.2 推荐路线（针对 `@amamo/mdx`）

**Phase 0（立即，零风险）**

1. `engines.node` 从 `>= 20.19` 上调到 `>= 22.13`（或直接 `>= 24`）。理由：Node 20 已 EOL（[nodejs.org](https://nodejs.org/en/about/previous-releases)），而 WASI 相关的 `finalizeBindings` 需要 24.4+（[nodejs.org: wasi](https://nodejs.org/api/wasi.html)）。这一步不改变任何二进制产物。
2. 修正 `build:native` **未带 `--release`** 的问题（[package.json](../../package.json)），否则本地/CI 之外的产物体积参考值会失真（当前 46.5 MB 是 dev profile）。

**Phase 1（已落地）：保持 7 个并行 job，压缩关键路径**

实测表明墙钟时间由"最慢的 build job + 串行校验"决定，因此不再追求减少 runner：

- **build job 免安装**：不再执行 `pnpm install`，直接用 `pnpm --package=@napi-rs/cli@3.11.1 dlx napi build ...` 调用构建 CLI；同时去掉 `actions/setup-node` 的 pnpm 缓存，避免 macOS 上约 96–101s 的 store 回写。代价是每次下载约 11 MB 的 CLI 及其依赖。
- **删除发布时重复的完整校验**：tag 指向的 commit 已经在 CI 跑过 `pnpm run check`，发布流程不再重跑一遍 format/lint/clippy/test/docs；发布只保留 build、artifact 结构校验、每个 target 的真实 `require()` 冒烟和 npm 打包检查。
- **publish 不再重编原生**：`dist/` 与根 `native.d.ts` 都是构建产物、不在 git 中，publish 只运行 `build:ts`，并从任一平台 artifact 复制 `native.d.ts`，避免为了补齐这两个文件再跑一次 native 构建。
- **缩小 publish 安装面**：`publish` 只需根包依赖，改为 `pnpm install --frozen-lockfile --filter @amamo/mdx --ignore-scripts`，避免为文档站安装 pagefind 等多平台二进制。
- **musl 冒烟镜像**：`node:20-alpine` 改为 `node:24-alpine`，与当前 LTS 对齐。
- **保留原生 x64 冒烟**：交叉编译 darwin-x64 已验证可行（arm64 主机产出 14 MB release `.node`），但 arm64 Node 无法加载 x64 插件；在没有 x64 Node/Rosetta 冒烟方案前，继续用 `macos-15-intel` 做真机构建 + 加载测试。
- **可选兜底**：若 Intel runner 队列或构建再次成为瓶颈，再切换为"arm64 交叉编译 + 独立 Intel 冒烟 job"，并用 `objdump`/`otool` 断言目标架构与最低部署版本。

预期关键路径：macOS/Windows/Linux 的 release 编译仍是 134–316s（并行），节省来自 build job 免安装（macOS 约 130–180s）和删掉重复的完整校验（约 143s 的 CI 时间）。墙钟下限约等于“最慢单个 target 的冷编译 + publish”，预计 7–8 分钟，需在下一次 tag 发布时复测。

**剩余时间的第一性原理**：7 个 target 的依赖图必须各编译一次，并行后墙钟下限就是最慢那个 target 的编译时间（当前约 316s）；这不是流程浪费，而是原生构建的固有成本。要再往下只有三种真实手段：

1. **更快的 runner**（更多 CPU 核，付费）；
2. **跨版本复用已编译产物且不额外跑构建**（例如把上次发布的依赖产物作为 artifact 保存/下载，或使用外部共享缓存）——注意 GitHub Actions cache 按 ref 隔离，不能直接复用；
3. **减少目标或依赖**（产品取舍，如去掉某个 target、裁剪依赖 feature）。

没有“零成本”的编译加速技巧；定时预热或发布前手动预热只是把编译搬到另一次运行，总工作量不变。

**Phase 2（可选，条件式）：WASM fallback**
前置 spike（按顺序，任何一步失败就停）：

1. `cargo build --target wasm32-wasip1-threads` 能过 `swc_core` / `ratex-*` / `zstd`（`zstd` 需开 `wasm` feature 或提供 `WASI_SDK_PATH`）；
2. `napi build --platform --release --target wasm32-wasip1-threads` 产出完整文件组（`.wasm` + `wasi.cjs` + `wasi-worker.mjs`）；
3. 用 `NAPI_RS_FORCE_WASI=error` 跑通现有 `src/__tests__`（该变量在 CLI 3.7+ 的生成 loader 中生效，[napi.rs](https://napi.rs/docs/concepts/webassembly)）；
4. 实测体积与冷启动；实测缓存目录读写（`fs::rename` 跨目录语义）。
   只有全部通过，才把它作为 `@amamo/mdx-wasm32-wasi` 可选包 + `src/native.ts` 的**第三级回退**，并且在文档里显式标注"实验性、非等价、非沙箱"（对齐 napi-rs 的措辞，[napi.rs](https://napi.rs/docs/concepts/webassembly) 与 [nodejs.org](https://nodejs.org/api/wasi.html)）。

**不做的事**

- **不做 macOS universal**：分布渠道是 npm + optionalDependencies，包管理器已按 `os`/`cpu` 过滤（[napi.rs: Getting started](https://napi.rs/docs/introduction/getting-started)），合并二进制只会让单包体积翻倍、编译次数不变（[napi.rs: Universalize](https://napi.rs/docs/cli/universalize)）。若将来出现"单个 `.node` 直发 Electron/离线部署"需求，再单独出 universal 产物。
- **不做纯 JS 回退**：等于重写 MDAST/HAST 管线、RaTeX SVG、SWC JSX 改写和 BLAKE3/Zstd 缓存（[architecture.md](../CODEMAPS/architecture.md)），维护成本远高于"多一个 wasm 目标"，且直接违背 README 的定位（[README.md](../../README.md)）。

### 4.3 一句话推荐

> **主路径继续是"每平台一份预编译原生插件"，保留 7 个并行 job，用免安装构建 + 并行校验压缩发布关键路径；WASM 只作为 Phase 2 的显式 fallback 进入，且必须以满足 3.3 的五个前提为先决条件；纯 JS 回退不进入路线图。**

---

## 5. 参考资料

**Node.js 官方文档**

- Node-API（ABI 稳定性、版本矩阵、Implications of ABI stability）：https://nodejs.org/api/n-api.html
- `node:wasi`（Stability 1、仅 preview1、preopens、安全模型、`finalizeBindings` v24.4.0）：https://nodejs.org/api/wasi.html
- `node:wasi`（Node 20 版本，无 `finalizeBindings`）：https://nodejs.org/docs/latest-v20.x/api/wasi.html
- Node.js 版本与 EOL 状态：https://nodejs.org/en/about/previous-releases

**napi-rs 官方文档**

- WebAssembly and WASI（唯一支持的 WASI 目标、产物清单、回退顺序、`NAPI_RS_FORCE_WASI`、preopen 根目录、COOP/COEP、内存配置）：https://napi.rs/docs/concepts/webassembly
- Cross build（决策矩阵、glibc 下限 2.17 / zig 2.28、macOS 仅纯 Rust 可交叉、xwin 与 MS 许可、musl）：https://napi.rs/docs/cross-build
- Build（三个 cross flag 均 experimental、WASI 的 `EMNAPI_LINK_DIR` 与 `WASI_SDK_PATH`、musl `crt-static`）：https://napi.rs/docs/cli/build
- Universalize（`lipo`、仅 macOS 可运行、需先构建两架构）：https://napi.rs/docs/cli/universalize
- Support and compatibility（ABI 边界、测试矩阵 Node 22/24/26、Bun/Deno WASI 缺口、CLI 的 Node/Rust 要求）：https://napi.rs/docs/more/support-compatibility
- Getting started（optional platform packages 与 `os`/`cpu`/`libc` 选择、`napi.targets` 不等于一次编译全平台）：https://napi.rs/docs/introduction/getting-started

**Rust 平台支持（rustc book）**

- `wasm32-wasip1`（Tier 2、线程/进程 spawn 报错、API 不再维护、可交叉编译）：https://doc.rust-lang.org/nightly/rustc/platform-support/wasm32-wasip1.html
- `wasm32-wasip1-threads`（Tier 2、实验状态、要求宿主实现 wasi-threads、Rust 自身不跑测试）：https://doc.rust-lang.org/nightly/rustc/platform-support/wasm32-wasip1-threads.html
- `wasm32-unknown-unknown`（无 OS 能力、`std::fs` 失败、默认 `panic=abort`、默认启用的 wasm features）：https://doc.rust-lang.org/nightly/rustc/platform-support/wasm32-unknown-unknown.html

**WebAssembly / WASI 规范与提案**

- WASI 版本与状态（0.1 Legacy / 0.2 Superseded / 0.3 Stable current）：https://wasi.dev/releases
- `wasi-threads` 提案（已标为 legacy、Phase 1、未来转向 shared-everything-threads）：https://github.com/WebAssembly/wasi-threads

**Node-API 仿真与工具链**

- emnapi（Node-API for wasm、与 napi-rs 的关系、COOP/COEP 响应头、浏览器主线程禁止 `Atomics.wait`、wasi-sdk ≥ 26、Node ≥ 22.12）：https://github.com/toyobayashi/emnapi
- `@napi-rs/wasm-runtime`（生成 loader 背后的运行时包）：https://www.npmjs.com/package/@napi-rs/wasm-runtime

**依赖与生态一手页面**

- SWC 的 wasm 产物（`@swc/wasm-web`，浏览器内同步 `transformSync`）：https://swc.rs/docs/usage/wasm
- `zstd` crate feature 列表（含 `wasm` feature）：https://docs.rs/crate/zstd/latest/features
- `blake3` crate feature 列表（含 `pure`、`wasm32_simd`）：https://docs.rs/crate/blake3/latest/features
- npm `package.json` 字段参考（`os` / `cpu` / `libc`）：https://docs.npmjs.com/cli/v11/configuring-npm/package-json

**仓库内文件（本文事实来源）**

- [package.json](../../package.json) · [Cargo.toml](../../Cargo.toml) · [Cargo.lock](../../Cargo.lock) · [src/native.ts](../../src/native.ts) · [native/src/lib.rs](../../native/src/lib.rs) · [native/src/cache.rs](../../native/src/cache.rs) · [release.yml](../../.github/workflows/release.yml) · [README.md](../../README.md) · [native-targets.mdx](../../apps/docs/docs/native-targets.mdx) · [architecture.md](../CODEMAPS/architecture.md)
