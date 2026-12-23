// NSH NAS 界面的无界面测试：验证分区渲染、主题切换持久化与主要控件。
import { expect, open, test } from "nsh/test";

test("renders the NAS dashboard sections", async () => {
  const app = await open("./App.tsx");
  const texts = app.texts();
  for (const label of [
    "NSH NAS",
    "服务配置",
    "FTP 服务",
    "mDNS 自动发现",
    "分享目录",
    "添加分享目录…",
    "访问密码",
    "保存密码",
    "ZeroTier 虚拟网",
    "网络 ID（16 位十六进制；留空即离开）",
    "离开网络",
    "局域网发现",
    "网络接口",
    "运行日志",
  ]) {
    expect(texts).toContain(label);
  }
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
