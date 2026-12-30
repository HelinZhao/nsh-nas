// NSH NAS 界面的无界面测试：验证侧边栏导航、各分区内容与主题切换持久化。
import { expect, open, test } from "nsh/test";

test("renders navigation and overview", async () => {
  const app = await open("./App.tsx", { locale: "zh-CN" });
  const texts = app.texts();
  for (const label of [
    "NSH NAS",
    "概览", "分享目录", "网络", "安全", "日志", "设置",
    "服务控制", "访问信息", "FTP 服务", "mDNS 自动发现", "SMB 文件共享",
    "WebDAV 服务", "WebDAV 地址", "ZeroTier 虚拟 IP",
  ]) {
    expect(texts).toContain(label);
  }
});

test("navigates to each section", async () => {
  const app = await open("./App.tsx", { locale: "zh-CN" });

  await app.press("role:tab[分享目录]");
  expect(app.texts().some((line) => line.includes("添加分享目录"))).toBe(true);
  expect(app.texts()).toContain("服务参数");
  expect(app.texts()).toContain("WebDAV 端口");
  expect(app.texts()).toContain("保存端口");

  await app.press("role:tab[网络]");
  expect(app.texts()).toContain("ZeroTier 虚拟网");
  expect(app.texts()).toContain("局域网发现");
  expect(app.texts()).toContain("网络接口");

  await app.press("role:tab[安全]");
  expect(app.texts()).toContain("访问密码");
  expect(app.texts()).toContain("保存密码");

  await app.press("role:tab[日志]");
  expect(app.texts()).toContain("运行日志");

  await app.press("role:tab[设置]");
  expect(app.texts()).toContain("外观");
  expect(app.texts()).toContain("启动与后台");
});

test("asks for elevation when enabling SMB without admin rights", async () => {
  // CI（windows-latest）以管理员身份运行，smb::is_admin() 为 true 时不会弹提权框；
  // 将 smbStatus 打桩为非管理员，确保稳定覆盖「请求提权」分支，不受运行环境权限影响。
  const app = await open("./App.tsx", {
    locale: "zh-CN",
    modules: {
      "nas-native": {
        "Nas.smbStatus": {
          admin: false,
          serviceRunning: true,
          shares: [],
          userspace: false,
          tempAccountEnabled: false,
          tempAccountActive: false,
          tempAccountUsername: "",
          tempAccountPassword: "",
        },
      },
    },
  });
  app.onDialog(() => "取消");
  await app.press("label:SMB 文件共享");
  await app.waitUntil(() => app.dialogs().length > 0);
  expect(app.dialogs()[0].title).toBe("需要管理员权限");
  expect(app.dialogs()[0].buttons).toContain("确定并提权");
});

test("toggles WebDAV service and updates its port", async () => {
  const app = await open("./App.tsx", { locale: "zh-CN", platform: "windows" });
  expect(app.texts()).toContain("WebDAV 服务");
  // headless 可能复用持久化配置，开关初始状态不固定，故断言点击产生对应切换日志。
  await app.press("label:WebDAV 服务");
  await app.press("role:tab[日志]");
  await app.waitUntil(() =>
    app.texts().some((t) => t === "WebDAV 服务已开启" || t === "WebDAV 服务已关闭"),
  );

  await app.press("role:tab[分享目录]");
  await app.press("role:button[保存端口]");
  await app.press("role:tab[日志]");
  await app.waitUntil(() => app.texts().some((t) => t.includes("WebDAV 端口已设为")));
  // 端口来自持久化配置，不写死具体数值，只校验保存日志格式正确。
  expect(app.texts().some((t) => /WebDAV 端口已设为 \d+/.test(t))).toBe(true);
});

test("switches appearance and keeps the choice in storage", async () => {
  const app = await open("./App.tsx", { locale: "zh-CN" });
  await app.press("role:tab[设置]");
  await app.press("role:button[深色]");
  await app.waitUntil(() => app.storage().appearance === "dark");
  expect(app.storage().appearance).toBe("dark");

  await app.press("role:button[浅色]");
  await app.waitUntil(() => app.storage().appearance === "light");
  expect(app.storage().appearance).toBe("light");

  await app.press("role:button[跟随系统]");
  await app.waitUntil(() => app.storage().appearance === "system");
  expect(app.storage().appearance).toBe("system");
});

test("refreshes LAN discovery manually and every 10 seconds", async () => {
  const app = await open("./App.tsx", { locale: "zh-CN", clock: {} });
  await app.press("role:tab[网络]");
  expect(app.texts()).toContain("自动刷新：每 10 秒");
  expect(app.texts().some((text) => text.startsWith("自动刷新：每 10 秒 · 上次刷新"))).toBe(false);

  await app.press("role:button[刷新局域网]");
  const afterManual = app.texts().find((text) => text.startsWith("自动刷新：每 10 秒 · 上次刷新"));
  expect(afterManual).toBeDefined();

  const clock = app.clock;
  if (!clock) throw new Error("manual clock was not enabled");
  await clock.runFor(10_000);
  const afterTimer = app.texts().find((text) => text.startsWith("自动刷新：每 10 秒 · 上次刷新"));
  expect(afterTimer).toBeDefined();
  expect(afterTimer === afterManual).toBe(false);

  await app.press("role:tab[日志]");
  expect(app.texts()).toContain("已手动刷新局域网设备");
});

test("background mode keeps services alive after closing the window", async () => {
  const app = await open("./App.tsx", { locale: "zh-CN", platform: "windows" });
  await app.press("role:tab[设置]");
  expect(app.texts()).toContain("后台任务模式");
  expect(app.texts()).toContain("开机自启");
  // headless 可能复用持久化配置，开关初始状态不固定，先归一到关闭态。
  if (app.texts().some((text) => text.includes("关闭窗口时隐藏到系统托盘"))) {
    await app.press("label:后台任务模式");
    await app.waitUntil(() =>
      app.texts().some((text) => text.includes("关闭窗口时退出应用并停止共享服务")),
    );
  }
  expect(app.texts()).toContain("关闭窗口时退出应用并停止共享服务。");

  await app.press("label:后台任务模式");
  await app.waitUntil(() =>
    app.texts().some((text) => text.includes("关闭窗口时隐藏到系统托盘")),
  );

  const win = app.window("main");
  await win.pressClose();
  expect(app.quit()).toBe(false);
  expect(win.state()?.visible).toBe(false);

  await app.reopen();
  await app.waitUntil(() => win.state()?.visible === true);
  await app.press("label:后台任务模式");
  await app.waitUntil(() => app.texts().includes("关闭窗口时退出应用并停止共享服务。"));
});

test("Android settings explain startup limits without Windows-only controls", async () => {
  const app = await open("./App.tsx", { locale: "zh-CN", platform: "android" });
  expect(app.texts().some((text) => text.includes("免 Root 用户态 SMB"))).toBe(true);
  await app.press("role:tab[分享目录]");
  expect(app.texts()).toContain("SMB 端口");
  expect(app.texts()).toContain("保存 SMB 端口");
  await app.press("role:tab[设置]");
  expect(app.texts()).toContain("Android 的进程与启动由系统管理");
  expect(app.texts().some((text) => text.includes("Android 版暂不支持开机自启动"))).toBe(true);
  expect(app.texts()).not.toContain("开机自启");
  expect(app.texts()).not.toContain("后台任务模式");
});

test("log console fills the remaining height and grows with the window", async () => {
  const normal = await open("./App.tsx", { locale: "zh-CN", platform: "windows", width: 1180, height: 840 });
  await normal.press("id:tab-logs");
  const normalHeight = normal.layout("id:log-console")?.height ?? 0;

  const large = await open("./App.tsx", { locale: "zh-CN", platform: "windows", width: 1180, height: 1120 });
  await large.press("id:tab-logs");
  const largeHeight = large.layout("id:log-console")?.height ?? 0;

  expect(normalHeight).toBeGreaterThan(300);
  expect(largeHeight - normalHeight).toBeGreaterThan(220);
});

test("log text is selectable and can be copied", async () => {
  const app = await open("./App.tsx", { locale: "zh-CN", platform: "windows", width: 1180, height: 840 });
  await app.press("role:tab[网络]");
  await app.press("id:refresh-lan");
  await app.press("role:tab[日志]");
  expect(app.texts()).toContain("拖动可选择日志文本，右键或 Ctrl/⌘+C 复制");

  await app.press("id:select-all-logs");
  await app.waitUntil(() => app.texts().some((text) => /^已选中 \d+ 个字符$/.test(text)));
  await app.press("id:copy-logs");
  await app.waitUntil(() => app.texts().includes("已复制"));
});

test("share rows expose an open button before remove", async () => {
  const app = await open("./App.tsx", { locale: "zh-CN", platform: "windows", width: 1180, height: 840 });
  await app.press("role:tab[分享目录]");
  expect(app.texts()).toContain("打开");
  expect(app.texts()).toContain("移除");
  expect(app.layout("id:open-share-0")).not.toBeNull();
});

test("share row toggles read-only permission", async () => {
  const app = await open("./App.tsx", { locale: "zh-CN", platform: "windows", width: 1180, height: 840 });
  await app.press("role:tab[分享目录]");
  expect(app.layout("id:readonly-share-0")).not.toBeNull();
  const before = app.texts().filter((t) => t === "只读").length;
  await app.press("id:readonly-share-0");
  await app.waitUntil(() => app.texts().filter((t) => t === "只读").length !== before);
  expect(Math.abs(app.texts().filter((t) => t === "只读").length - before)).toBe(1);
  // 切回原状态，避免影响同批次其他测试。
  await app.press("id:readonly-share-0");
  await app.waitUntil(() => app.texts().filter((t) => t === "只读").length === before);
});

test("FTPS toggle shows a certificate fingerprint and restores plain FTP", async () => {
  const app = await open("./App.tsx", { locale: "zh-CN", platform: "windows", width: 1180, height: 1000 });
  await app.press("role:tab[安全]");
  expect(app.texts()).toContain("FTPS 传输加密");
  expect(app.texts()).toContain("未启用");

  await app.press("label:启用 FTPS");
  await app.waitUntil(() => app.layout("id:ftps-fingerprint") !== null);
  expect(app.texts()).toContain("强制 TLS");
  const fingerprintBlock = app.texts().find((text) => /^[0-9A-F]{2}:/.test(text)) ?? "";
  const fingerprintBytes = fingerprintBlock.split(/[:\s]+/).filter(Boolean);
  expect(fingerprintBytes.length).toBe(32);
  expect(fingerprintBytes.every((byte) => /^[0-9A-F]{2}$/.test(byte))).toBe(true);
  expect(app.texts().join("")).toContain("cert.pem");

  await app.press("label:启用 FTPS");
  await app.waitUntil(() => app.texts().includes("未启用"));
  expect(app.layout("id:ftps-fingerprint")).toBeNull();
});

test("SMB temporary account explains its prerequisite while SMB is off", async () => {
  const app = await open("./App.tsx", { locale: "zh-CN", platform: "windows" });
  await app.press("role:tab[安全]");
  expect(app.texts()).toContain("临时专用账号");
  expect(app.texts()).toContain("先开启 SMB 文件共享后再启用。");
  expect(app.layout("id:smb-temp-account-toggle")).not.toBeNull();
  expect(app.texts()).not.toContain("本次会话的 SMB 临时凭据");
});
