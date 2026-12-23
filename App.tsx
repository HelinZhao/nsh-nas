import {
  mount,
  signal,
  setColorScheme,
  Storage,
  Text,
  View,
  Scroll,
} from "nsh";
import { addTranslations } from "nsh/i18n";
import { AlertDialog } from "nsh/base";
import { Application } from "nsh/desktop";
import { Button } from "shadcn-nsh/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "shadcn-nsh/card";
import { Badge } from "shadcn-nsh/badge";
import { Switch } from "shadcn-nsh/switch";
import { Input } from "shadcn-nsh/input";
import { PasswordInput } from "shadcn-nsh/password-input";
import { Separator } from "shadcn-nsh/separator";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "shadcn-nsh/tabs";
import { colors } from "shadcn-nsh/theme";
import { Nas, type ConfigJs, type EventJs, type IfaceJs, type SmbStatusJs, type ZtStatusJs } from "nas-native";

type Appearance = "system" | "light" | "dark";

const APPEARANCE_KEY = "appearance";

// lucide 图标节点（[tag, attrs][]，与 shadcn-nsh 内置图标同一套 SVG 家族）。
const ICON_HOME = [["path", { d: "M15 21v-8a1 1 0 0 0-1-1h-4a1 1 0 0 0-1 1v8" }], ["path", { d: "M3 10a2 2 0 0 1 .709-1.528l7-5.999a2 2 0 0 1 2.582 0l7 5.999A2 2 0 0 1 21 10v9a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z" }]] as const;
const ICON_FOLDER = [["path", { d: "m6 14 1.5-2.9A2 2 0 0 1 9.24 10H20a2 2 0 0 1 1.94 2.5l-1.54 6a2 2 0 0 1-1.95 1.5H4a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h3.9a2 2 0 0 1 1.69.9l.81 1.2a2 2 0 0 0 1.67.9H18a2 2 0 0 1 2 2v2" }]] as const;
const ICON_NETWORK = [["rect", { x: "16", y: "16", width: "6", height: "6", rx: "1" }], ["rect", { x: "2", y: "16", width: "6", height: "6", rx: "1" }], ["rect", { x: "9", y: "2", width: "6", height: "6", rx: "1" }], ["path", { d: "M5 16v-3a1 1 0 0 1 1-1h12a1 1 0 0 1 1 1v3" }], ["path", { d: "M12 12V8" }]] as const;
const ICON_SHIELD = [["path", { d: "M20 13c0 5-3.5 7.5-7.66 8.95a1 1 0 0 1-.67-.01C7.5 20.5 4 18 4 13V6a1 1 0 0 1 1-1c2 0 4.5-1.2 6.24-2.72a1.17 1.17 0 0 1 1.52 0C14.51 3.81 17 5 19 5a1 1 0 0 1 1 1z" }]] as const;
const ICON_LOGS = [["path", { d: "M8 2h8a2 2 0 0 1 2 2v16a2 2 0 0 1-2 2H8a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2z" }], ["path", { d: "M10 7h4" }], ["path", { d: "M10 11h4" }], ["path", { d: "M10 15h4" }]] as const;

// 补齐 shadcn-nsh PasswordInput 用的显隐文案（中英文）。
addTranslations({
  "zh-CN": { "ui.passwordInput.show": "显示密码", "ui.passwordInput.hide": "隐藏密码" },
  "en-US": { "ui.passwordInput.show": "Show password", "ui.passwordInput.hide": "Hide password" },
});

interface Device {
  name: string;
  detail: string;
  isSelf: boolean;
}

function App() {
  const cfg = signal<ConfigJs>(Nas.config());
  const ftpOn = signal(cfg().ftpEnabled);
  const mdnsOn = signal(cfg().mdnsEnabled);
  const appearance = signal<Appearance>("system");
  const primaryIp = signal(Nas.primaryIp());
  const interfaces = signal<IfaceJs[]>(Nas.interfaces());
  const devices = signal<Device[]>([]);
  const logs = signal<string[]>([]);
  const shareDirs = signal<string[]>(cfg().shareDirs);
  const username = signal(cfg().username);
  const password = signal(cfg().password);
  const picking = signal(false);
  const ztInput = signal(cfg().ztNetworkId);
  const ztStatus = signal<ZtStatusJs>(Nas.ztStatus());
  const smbStatus = signal<SmbStatusJs>(Nas.smbStatus());
  const smbOn = signal(cfg().smbEnabled);

  // 恢复外观偏好（跟随系统 / 浅色 / 深色）。
  void Storage.getItem(APPEARANCE_KEY).then((value) => {
    const mode = (value === "light" || value === "dark" ? value : "system") as Appearance;
    appearance.set(mode);
    setColorScheme(mode);
  });

  // 恢复服务状态（按配置启动 FTP / mDNS / ZeroTier）。
  try {
    Nas.restore();
  } catch (e) {
    logs.update((l) => [...l, `恢复服务失败: ${String(e)}`].slice(-100));
  }

  // 轮询后台事件，更新 UI（根组件存活于整个应用，定时器无需清理）。
  setInterval(() => {
    let events: EventJs[] = [];
    try {
      events = Nas.pollEvents();
    } catch {
      return;
    }
    for (const ev of events) {
      switch (ev.kind) {
        case "ftp":
          ftpOn.set(ev.on);
          break;
        case "mdns":
          mdnsOn.set(ev.on);
          break;
        case "device":
          devices.update((list) => {
            const next = list.filter((d) => d.name !== ev.text);
            return [...next, { name: ev.text, detail: ev.detail, isSelf: ev.isSelf }];
          });
          break;
        case "lost":
          devices.update((list) => list.filter((d) => d.name !== ev.text));
          break;
        case "log":
        case "error":
          logs.update((l) => [...l, ev.text].slice(-100));
          break;
      }
    }
    ztStatus.set(Nas.ztStatus());
    smbStatus.set(Nas.smbStatus());
  }, 300);

  const setAppearance = (mode: Appearance) => {
    appearance.set(mode);
    setColorScheme(mode);
    void Storage.setItem(APPEARANCE_KEY, mode);
  };

  // FTP 正在运行时改配置后重启，使密码/目录立即生效。
  const restartFtpIfRunning = () => {
    if (ftpOn()) {
      try {
        Nas.setFtp(false);
        Nas.setFtp(true);
      } catch (e) {
        logs.update((l) => [...l, `重启 FTP 失败: ${String(e)}`].slice(-100));
      }
    }
  };

  const toggleFtp = (checked: boolean) => {
    try {
      Nas.setFtp(checked);
      ftpOn.set(checked);
    } catch (e) {
      logs.update((l) => [...l, `FTP 切换失败: ${String(e)}`].slice(-100));
    }
  };

  const toggleMdns = (checked: boolean) => {
    try {
      Nas.setMdns(checked);
      mdnsOn.set(checked);
    } catch (e) {
      logs.update((l) => [...l, `mDNS 切换失败: ${String(e)}`].slice(-100));
    }
  };

  const addShareDir = async () => {
    if (picking()) return;
    picking.set(true);
    try {
      const paths = await Nas.pickFolder();
      for (const p of paths) {
        Nas.addShareDir(p);
      }
      if (paths.length > 0) {
        shareDirs.set(Nas.config().shareDirs);
        restartFtpIfRunning();
        logs.update((l) => [...l, `已添加 ${paths.length} 个分享目录`].slice(-100));
      }
    } catch (e) {
      logs.update((l) => [...l, `添加目录失败: ${String(e)}`].slice(-100));
    } finally {
      picking.set(false);
    }
  };

  const removeShareDir = (path: string) => {
    try {
      Nas.removeShareDir(path);
      shareDirs.set(Nas.config().shareDirs);
      restartFtpIfRunning();
    } catch (e) {
      logs.update((l) => [...l, `删除目录失败: ${String(e)}`].slice(-100));
    }
  };

  const savePassword = () => {
    try {
      Nas.setPassword(username(), password());
      restartFtpIfRunning();
      const msg = username() ? "访问密码已设置" : "已切换为匿名访问";
      logs.update((l) => [...l, msg].slice(-100));
    } catch (e) {
      logs.update((l) => [...l, `保存密码失败: ${String(e)}`].slice(-100));
    }
  };

  const applyZtNetwork = () => {
    try {
      Nas.setZtNetwork(ztInput());
      ztStatus.set(Nas.ztStatus());
      logs.update((l) => [...l, ztInput().trim() ? "ZeroTier 网络已更新" : "已离开 ZeroTier 网络"].slice(-100));
    } catch (e) {
      logs.update((l) => [...l, `ZeroTier 设置失败: ${String(e)}`].slice(-100));
    }
  };

  const toggleSmb = async (checked: boolean) => {
    if (checked && !smbStatus().admin) {
      // Windows 无法原地提权：弹确认框，用户同意后通过 UAC 以管理员身份重启应用。
      const res = await AlertDialog.show({
        title: "需要管理员权限",
        description: "创建 SMB 共享需要管理员权限。点击“确定”后将弹出系统授权并重启本应用，重启后自动开启 SMB 共享。",
        actions: [
          { id: "ok", label: "确定并提权", role: "default" },
          { id: "cancel", label: "取消", role: "cancel" },
        ],
      });
      if (res.action !== "ok") {
        smbOn.set(false);
        return;
      }
      try {
        Nas.elevateAndEnableSmb();
        logs.update((l) => [...l, "正在请求管理员权限并重启…"].slice(-100));
        // 新管理员进程已启动，旧进程优雅退出，释放窗口与资源。
        Application.quit();
      } catch (e) {
        smbOn.set(false);
        logs.update((l) => [...l, `提权失败: ${String(e)}`].slice(-100));
      }
      return;
    }
    try {
      Nas.setSmb(checked);
      smbOn.set(checked);
      smbStatus.set(Nas.smbStatus());
      logs.update((l) => [...l, checked ? "SMB 共享已开启" : "SMB 共享已关闭"].slice(-100));
    } catch (e) {
      smbOn.set(false);
      logs.update((l) => [...l, `SMB 操作失败: ${String(e)}`].slice(-100));
    }
  };

  const themeModes: { id: Appearance; label: string }[] = [
    { id: "system", label: "跟随系统" },
    { id: "light", label: "浅色" },
    { id: "dark", label: "深色" },
  ];

  const dirName = (p: string) => {
    const parts = p.replace(/\\/g, "/").split("/").filter(Boolean);
    return parts[parts.length - 1] ?? p;
  };

  return (
    <View style={{ flex: 1, backgroundColor: colors.background }}>
      {/* 顶部标题栏 */}
      <View
        style={{
          flexDirection: "row",
          flexWrap: "wrap",
          alignItems: "center",
          justifyContent: "space-between",
          rowGap: 10,
          columnGap: 12,
          paddingHorizontal: 24,
          paddingVertical: 14,
          borderBottomWidth: 1,
          borderBottomColor: colors.border,
        }}
      >
        <View style={{ flexDirection: "row", alignItems: "center", gap: 10 }}>
          <Text style={{ fontSize: 20, fontWeight: "700", color: colors.foreground }}>
            NSH NAS
          </Text>
          <Badge variant={ftpOn() ? "default" : "outline"}>FTP</Badge>
          <Badge variant={mdnsOn() ? "default" : "outline"}>mDNS</Badge>
          <Badge variant={ztStatus().online ? "default" : "outline"}>ZeroTier</Badge>
          <Badge variant={smbOn() ? "default" : "outline"}>SMB</Badge>
        </View>
        <View style={{ flexDirection: "row", flexWrap: "wrap", alignItems: "center", gap: 10 }}>
          <Text style={{ fontSize: 13, color: colors.mutedForeground }}>
            {`本机 IP: ${primaryIp()}`}
          </Text>
          <View style={{ flexDirection: "row", gap: 4, padding: 4, borderRadius: 10, borderWidth: 1, borderColor: colors.border }}>
            {themeModes.map((m) => (
              <Button
                testID={`appearance-${m.id}`}
                size="sm"
                variant={appearance() === m.id ? "default" : "ghost"}
                onPress={() => setAppearance(m.id)}
              >
                {m.label}
              </Button>
            ))}
          </View>
        </View>
      </View>

      {/* 侧边栏工作区 */}
      <Tabs
        orientation="vertical"
        defaultValue="overview"
        style={{ flex: 1, padding: 16 }}
      >
        <TabsList variant="line" size="md" style={{ width: 148 }}>
          <TabsTrigger value="overview" icon={ICON_HOME}>概览</TabsTrigger>
          <TabsTrigger value="shares" icon={ICON_FOLDER}>分享目录</TabsTrigger>
          <TabsTrigger value="network" icon={ICON_NETWORK}>网络</TabsTrigger>
          <TabsTrigger value="security" icon={ICON_SHIELD}>安全</TabsTrigger>
          <TabsTrigger value="logs" icon={ICON_LOGS}>日志</TabsTrigger>
        </TabsList>

        {/*
          TabsContent 由 Tabs 控制显隐；用 flex:1 + minHeight:0 让内容区独立滚动，
          侧边栏保持固定。各分区内容按职责拆分，避免全部堆在一页。
        */}
        <View style={{ flex: 1, minWidth: 0, minHeight: 0 }}>
          <TabsContent value="overview" style={{ flex: 1 }}>
            <Scroll style={{ flex: 1 }}>
              <View style={{ gap: 20 }}>
                <Card>
                  <CardHeader>
                    <CardTitle>服务状态</CardTitle>
                    <CardDescription>局域网与虚拟网服务总览</CardDescription>
                  </CardHeader>
                  <CardContent>
                    <View style={{ gap: 16 }}>
                      <View style={{ flexDirection: "row", alignItems: "center", justifyContent: "space-between" }}>
                        <View style={{ gap: 2 }}>
                          <Text style={{ fontSize: 14, fontWeight: "500", color: colors.foreground }}>FTP 服务</Text>
                          <Text style={{ fontSize: 12, color: colors.mutedForeground }}>{`监听 0.0.0.0:${cfg().ftpPort}，提供文件共享`}</Text>
                        </View>
                        <Switch checked={ftpOn()} onCheckedChange={toggleFtp} />
                      </View>
                      <Separator />
                      <View style={{ flexDirection: "row", alignItems: "center", justifyContent: "space-between" }}>
                        <View style={{ gap: 2 }}>
                          <Text style={{ fontSize: 14, fontWeight: "500", color: colors.foreground }}>mDNS 自动发现</Text>
                          <Text style={{ fontSize: 12, color: colors.mutedForeground }}>广播 _nasapp._tcp.local. 服务</Text>
                        </View>
                        <Switch checked={mdnsOn()} onCheckedChange={toggleMdns} />
                      </View>
                      <Separator />
                      <View style={{ flexDirection: "row", alignItems: "center", justifyContent: "space-between" }}>
                        <View style={{ gap: 2 }}>
                          <Text style={{ fontSize: 14, fontWeight: "500", color: colors.foreground }}>SMB 文件共享</Text>
                          <Text style={{ fontSize: 12, color: colors.mutedForeground }}>
                            {!smbStatus().serviceRunning
                              ? "系统 SMB 服务未运行"
                              : !smbStatus().admin
                                ? "需以管理员身份运行以创建共享"
                                : `${smbStatus().shares.length} 个共享 · 物理网 + ZeroTier`}
                          </Text>
                        </View>
                        <Switch accessibilityLabel="SMB 文件共享" checked={smbOn()} onCheckedChange={toggleSmb} />
                      </View>
                      <Separator />
                      <View style={{ flexDirection: "row", justifyContent: "space-between", alignItems: "center" }}>
                        <Text style={{ fontSize: 14, color: colors.foreground }}>分享目录</Text>
                        <Badge variant="outline">{`${shareDirs().length} 个`}</Badge>
                      </View>
                      <View style={{ flexDirection: "row", justifyContent: "space-between", alignItems: "center" }}>
                        <Text style={{ fontSize: 14, color: colors.foreground }}>局域网设备</Text>
                        <Badge variant="outline">{`${devices().length} 台`}</Badge>
                      </View>
                      <View style={{ flexDirection: "row", justifyContent: "space-between", alignItems: "center" }}>
                        <Text style={{ fontSize: 14, color: colors.foreground }}>ZeroTier 虚拟 IP</Text>
                        <Text style={{ fontSize: 13, color: colors.mutedForeground }}>
                          {ztStatus().virtualIp || "未加入网络"}
                        </Text>
                      </View>
                    </View>
                  </CardContent>
                </Card>
              </View>
            </Scroll>
          </TabsContent>

          <TabsContent value="shares" style={{ flex: 1 }}>
            <Scroll style={{ flex: 1 }}>
              <View style={{ gap: 20 }}>
                <Card>
                  <CardHeader>
                    <CardTitle>分享目录</CardTitle>
                    <CardDescription>{`${shareDirs().length} 个目录；FTP 与 SMB 共用，FTP 根目录下以文件夹名呈现`}</CardDescription>
                  </CardHeader>
                  <CardContent>
                    <View style={{ gap: 8 }}>
                      {shareDirs().length === 0 ? (
                        <Text style={{ fontSize: 13, color: colors.mutedForeground }}>还没有分享目录，请点击下方按钮添加。</Text>
                      ) : (
                        shareDirs().map((p) => (
                          <View
                            style={{ flexDirection: "row", alignItems: "center", gap: 8, paddingVertical: 6, borderBottomWidth: 1, borderBottomColor: colors.border }}
                          >
                            <View style={{ flex: 1, gap: 2 }}>
                              <Text style={{ fontSize: 13, fontWeight: "500", color: colors.foreground }}>{dirName(p)}</Text>
                              <Text style={{ fontSize: 11, color: colors.mutedForeground }}>{p}</Text>
                            </View>
                            <Button size="sm" variant="ghost" onPress={() => removeShareDir(p)}>
                              移除
                            </Button>
                          </View>
                        ))
                      )}
                      <Button variant="outline" size="sm" onPress={addShareDir}>
                        {picking() ? "选择中…" : "添加分享目录…"}
                      </Button>
                    </View>
                  </CardContent>
                </Card>

                <Card>
                  <CardHeader>
                    <CardTitle>服务参数</CardTitle>
                  </CardHeader>
                  <CardContent>
                    <View style={{ gap: 12 }}>
                      <View style={{ gap: 6 }}>
                        <Text style={{ fontSize: 13, color: colors.mutedForeground }}>FTP 端口</Text>
                        <Input value={String(cfg().ftpPort)} readOnly />
                      </View>
                      <View style={{ gap: 6 }}>
                        <Text style={{ fontSize: 13, color: colors.mutedForeground }}>实例名称</Text>
                        <Input value={cfg().instanceName} readOnly />
                      </View>
                    </View>
                  </CardContent>
                </Card>
              </View>
            </Scroll>
          </TabsContent>

          <TabsContent value="network" style={{ flex: 1 }}>
            <Scroll style={{ flex: 1 }}>
              <View style={{ gap: 20 }}>
                {/* ZeroTier 虚拟网 */}
                <Card>
                  <CardHeader>
                    <CardTitle>ZeroTier 虚拟网</CardTitle>
                    <CardDescription>
                      {`节点 ${ztStatus().nodeId || "启动中…"} · ${ztStatus().online ? "在线" : "等待网络"}`}
                    </CardDescription>
                  </CardHeader>
                  <CardContent>
                    <View style={{ gap: 12 }}>
                      <View style={{ flexDirection: "row", alignItems: "center", gap: 8 }}>
                        <Badge variant={ztStatus().online ? "default" : "outline"}>
                          {ztStatus().online ? "节点在线" : "节点离线"}
                        </Badge>
                        {ztStatus().virtualIp && (
                          <Badge variant="outline">{`虚拟 IP: ${ztStatus().virtualIp}`}</Badge>
                        )}
                      </View>
                      <View style={{ gap: 6 }}>
                        <Text style={{ fontSize: 13, color: colors.mutedForeground }}>
                          网络 ID（16 位十六进制；留空即离开）
                        </Text>
                        <Input
                          value={ztInput()}
                          onValueChange={(v) => ztInput.set(v)}
                          placeholder="例如 8056c2e21c000001"
                        />
                      </View>
                      <View style={{ flexDirection: "row", gap: 8 }}>
                        <Button size="sm" onPress={applyZtNetwork}>
                          {ztInput().trim() ? "加入网络" : "离开网络"}
                        </Button>
                      </View>
                      <Text style={{ fontSize: 12, color: colors.mutedForeground }}>
                        加入后，FTP 与 SMB 会同时监听物理网与 ZeroTier 虚拟 IP（分别需对应服务开启）
                      </Text>
                    </View>
                  </CardContent>
                </Card>

                {/* 局域网发现 */}
                <Card>
                  <CardHeader>
                    <CardTitle>局域网发现</CardTitle>
                    <CardDescription>{`${devices().length} 台设备`}</CardDescription>
                  </CardHeader>
                  <CardContent>
                    {devices().length === 0 ? (
                      <Text style={{ fontSize: 13, color: colors.mutedForeground }}>
                        正在搜索 _nasapp._tcp.local. 服务…
                      </Text>
                    ) : (
                      <View style={{ gap: 8 }}>
                        {devices().map((d) => (
                          <View
                            style={{ flexDirection: "row", alignItems: "center", justifyContent: "space-between", paddingVertical: 8, borderBottomWidth: 1, borderBottomColor: colors.border }}
                          >
                            <View style={{ flexDirection: "row", alignItems: "center", gap: 8, flex: 1 }}>
                              <Text style={{ fontSize: 13, color: colors.foreground }}>{d.name}</Text>
                              {d.isSelf && <Badge variant="outline">本机</Badge>}
                            </View>
                            <Text style={{ fontSize: 12, color: colors.mutedForeground }}>{d.detail}</Text>
                          </View>
                        ))}
                      </View>
                    )}
                  </CardContent>
                </Card>

                {/* 网络接口 */}
                <Card>
                  <CardHeader>
                    <CardTitle>网络接口</CardTitle>
                  </CardHeader>
                  <CardContent>
                    <View style={{ gap: 4 }}>
                      {interfaces().map((i) => (
                        <View style={{ flexDirection: "row", gap: 12 }}>
                          <Text style={{ fontSize: 13, width: 130, color: colors.foreground }}>{i.ip}</Text>
                          <Text style={{ fontSize: 12, color: colors.mutedForeground }}>{i.name}</Text>
                        </View>
                      ))}
                    </View>
                  </CardContent>
                </Card>
              </View>
            </Scroll>
          </TabsContent>

          <TabsContent value="security" style={{ flex: 1 }}>
            <Scroll style={{ flex: 1 }}>
              <Card>
                <CardHeader>
                  <CardTitle>访问密码</CardTitle>
                  <CardDescription>设置后 FTP 客户端需输入用户名与密码；留空用户名即匿名访问</CardDescription>
                </CardHeader>
                <CardContent>
                  <View style={{ gap: 12 }}>
                    <View style={{ gap: 6 }}>
                      <Text style={{ fontSize: 13, color: colors.mutedForeground }}>用户名</Text>
                      <Input value={username()} onValueChange={(v) => username.set(v)} placeholder="留空为匿名" />
                    </View>
                    <View style={{ gap: 6 }}>
                      <Text style={{ fontSize: 13, color: colors.mutedForeground }}>密码</Text>
                      <PasswordInput value={password()} onValueChange={(v) => password.set(v)} placeholder="访问密码" />
                    </View>
                    <View style={{ flexDirection: "row" }}>
                      <Button size="sm" onPress={savePassword}>保存密码</Button>
                    </View>
                  </View>
                </CardContent>
              </Card>
            </Scroll>
          </TabsContent>

          <TabsContent value="logs" style={{ flex: 1 }}>
            <Card style={{ flex: 1 }}>
              <CardHeader>
                <CardTitle>运行日志</CardTitle>
                <CardDescription>服务状态与错误实时记录</CardDescription>
              </CardHeader>
              <CardContent style={{ flex: 1 }}>
                <View style={{ flex: 1, minHeight: 240, borderRadius: 8, padding: 12, backgroundColor: colors.muted }}>
                  <Scroll style={{ flex: 1 }}>
                    {logs().map((line) => (
                      <Text style={{ fontSize: 12, color: colors.mutedForeground }}>
                        {line}
                      </Text>
                    ))}
                  </Scroll>
                </View>
              </CardContent>
            </Card>
          </TabsContent>
        </View>
      </Tabs>
    </View>
  );
}

mount(App);
