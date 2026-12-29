//! Web 远程管理登录门：浏览器打开 A 机 serve 的静态包后，先校验凭据，
//! 成功后切换到 `RemoteNasClient` 并挂载与本机完全相同的界面。

import { signal, Text, View } from "nsh";
import { setNasClient } from "./nas-client";
import { probeAuth, RemoteNasClient, type RemoteAuth, type RemoteConnection } from "./remote-nas-client";
import { ActionButton, Card, Field, SectionTitle, TextInput } from "./ui";

export function RemoteLogin(props: {
  onConnection: (connection: RemoteConnection) => void;
  onConnected: () => void;
}) {
  const username = signal("");
  const password = signal("");
  const busy = signal(false);
  const error = signal("");

  const submit = async () => {
    if (busy()) return;
    const auth: RemoteAuth = { username: username(), password: password() };
    busy.set(true);
    error.set("");
    try {
      const result = await probeAuth(auth);
      if (!result.ok) {
        error.set(result.error);
        return;
      }
      const client = new RemoteNasClient(auth, props.onConnection);
      // 等首次 /api/state 拉取完成再挂载界面，避免以空缓存初始化各个 signal
      // （分享目录、FTPS 开关、本机 IP 等），导致远程显示与本机不一致。
      await client.waitReady();
      setNasClient(client);
      props.onConnected();
    } catch (e) {
      error.set(`登录失败: ${String(e)}`);
    } finally {
      busy.set(false);
    }
  };

  return (
    <View class="flex-1 items-center justify-center bg-background p-6">
      <View style={{ width: "100%", maxWidth: 420 }}>
        <Card>
          <SectionTitle
            title="远程管理 NSH NAS"
            subtitle="输入这台 NAS 的访问用户名和密码以管理共享服务"
          />
          <Field label="用户名" required>
            <TextInput
              value={username()}
              onChange={(v) => username.set(v)}
              placeholder="NAS 上设置的访问用户名"
              accessibilityLabel="远程用户名"
              onSubmit={() => void submit()}
            />
          </Field>
          <Field label="密码" required>
            <TextInput
              value={password()}
              onChange={(v) => password.set(v)}
              placeholder="NAS 上设置的访问密码"
              masked={true}
              accessibilityLabel="远程密码"
              onSubmit={() => void submit()}
            />
          </Field>
          <If when={error() !== ""}>
            <Text class="text-xs text-destructive">{error()}</Text>
          </If>
          <ActionButton
            label={busy() ? "连接中…" : "连接并管理"}
            tone="primary"
            busy={busy()}
            disabled={busy()}
            onPress={() => void submit()}
          />
          <Text class="text-[11px] leading-4 text-muted-foreground">
            凭据仅用于向这台 NAS 验证身份，不会保存在浏览器中。
          </Text>
        </Card>
      </View>
    </View>
  );
}
