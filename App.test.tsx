// NSH NAS 界面的无界面测试：验证侧边栏导航、各分区内容与主题切换持久化。
import { expect, open, test } from "nsh/test";

test("renders navigation and overview", async () => {
  const app = await open("./App.tsx", { locale: "zh-CN" });
  const texts = app.texts();
  for (const label of [
    "NSH NAS",
    "概览", "分享目录", "网络", "安全", "日志",
    "服务状态", "FTP 服务", "mDNS 自动发现", "SMB 文件共享",
    "ZeroTier 虚拟 IP", "局域网与虚拟网服务总览",
  ]) {
    expect(texts).toContain(label);
  }
});

test("navigates to each section", async () => {
  const app = await open("./App.tsx", { locale: "zh-CN" });

  await app.press("role:tab[分享目录]");
  expect(app.texts()).toContain("添加分享目录…");
  expect(app.texts()).toContain("服务参数");

  await app.press("role:tab[网络]");
  expect(app.texts()).toContain("ZeroTier 虚拟网");
  expect(app.texts()).toContain("局域网发现");
  expect(app.texts()).toContain("网络接口");

  await app.press("role:tab[安全]");
  expect(app.texts()).toContain("访问密码");
  expect(app.texts()).toContain("保存密码");

  await app.press("role:tab[日志]");
  expect(app.texts()).toContain("运行日志");
});

test("asks for elevation when enabling SMB without admin rights", async () => {
  const app = await open("./App.tsx", { locale: "zh-CN" });
  // headless 环境非管理员，点击 SMB 开关应弹出提权确认框。
  app.onDialog(() => "取消");
  await app.press("label:SMB 文件共享");
  await app.waitUntil(() => app.dialogs().length > 0);
  expect(app.dialogs()[0].title).toBe("需要管理员权限");
  expect(app.dialogs()[0].buttons).toContain("确定并提权");
});

test("switches appearance and keeps the choice in storage", async () => {
  const app = await open("./App.tsx", { locale: "zh-CN" });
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
