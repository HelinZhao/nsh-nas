//! NAS 数据层入口。
//!
//! UI 只依赖 `NasClient` 接口与 `nas` 代理；本地实现 `LocalNasClient` 直接转发
//! 到进程内原生模块（零 HTTP、零序列化），远程实现 `RemoteNasClient` 走 HTTP。
//! 通过 `setNasClient` 在运行期切换实现，界面代码无需改动。

import { Nas } from "nas-native";
import type {
  AndroidDirectoryJs,
  AndroidStorageStatusJs,
  ConfigJs,
  EventJs,
  FtpsInfoJs,
  IfaceJs,
  NasClient,
  SmbStatusJs,
  ZtStatusJs,
} from "./nas-types";

export type {
  AndroidDirEntryJs,
  AndroidDirectoryJs,
  AndroidStorageStatusJs,
  ConfigJs,
  EventJs,
  FtpsInfoJs,
  IfaceJs,
  NasClient,
  RemoteState,
  SmbStatusJs,
  ZtStatusJs,
} from "./nas-types";

/** 本地实现：每个方法一行转发到进程内原生模块，行为与旧代码逐字节一致。 */
export class LocalNasClient implements NasClient {
  restore(): void {
    Nas.restore();
  }
  config(): ConfigJs {
    return Nas.config();
  }
  setFtp(enabled: boolean): void {
    Nas.setFtp(enabled);
  }
  setMdns(enabled: boolean): void {
    Nas.setMdns(enabled);
  }
  pollEvents(): EventJs[] {
    return Nas.pollEvents();
  }
  refreshDiscovery(): void {
    Nas.refreshDiscovery();
  }
  ftpsInfo(): FtpsInfoJs {
    return Nas.ftpsInfo();
  }
  setFtps(enabled: boolean): void {
    Nas.setFtps(enabled);
  }
  primaryIp(): string {
    return Nas.primaryIp();
  }
  interfaces(): IfaceJs[] {
    return Nas.interfaces();
  }
  setBackgroundMode(enabled: boolean): void {
    Nas.setBackgroundMode(enabled);
  }
  androidStorageStatus(): AndroidStorageStatusJs {
    return Nas.androidStorageStatus();
  }
  openAndroidStorageSettings(): void {
    Nas.openAndroidStorageSettings();
  }
  listAndroidDirectories(path: string): AndroidDirectoryJs {
    return Nas.listAndroidDirectories(path);
  }
  listDir(path: string): AndroidDirectoryJs {
    return Nas.listDir(path);
  }
  async listDirAsync(path: string): Promise<AndroidDirectoryJs> {
    return Nas.listDir(path);
  }
  addShareDir(path: string): void {
    Nas.addShareDir(path);
  }
  removeShareDir(path: string): void {
    Nas.removeShareDir(path);
  }
  setShareReadonly(path: string, readOnly: boolean): void {
    Nas.setShareReadonly(path, readOnly);
  }
  setPassword(username: string, password: string): void {
    Nas.setPassword(username, password);
  }
  setZtNetwork(networkId: string): void {
    Nas.setZtNetwork(networkId);
  }
  ztStatus(): ZtStatusJs {
    return Nas.ztStatus();
  }
  setSmb(enabled: boolean): void {
    Nas.setSmb(enabled);
  }
  setSmbPort(port: number): void {
    Nas.setSmbPort(port);
  }
  setSmbTempAccount(enabled: boolean): void {
    Nas.setSmbTempAccount(enabled);
  }
  cleanupSmbAccountOnQuit(): void {
    Nas.cleanupSmbAccountOnQuit();
  }
  elevateAndEnableSmb(): void {
    Nas.elevateAndEnableSmb();
  }
  smbStatus(): SmbStatusJs {
    return Nas.smbStatus();
  }
  setWebdav(enabled: boolean): void {
    Nas.setWebdav(enabled);
  }
  setWebdavPort(port: number): void {
    Nas.setWebdavPort(port);
  }
  setAdmin(enabled: boolean): void {
    Nas.setAdmin(enabled);
  }
  setAdminPort(port: number): void {
    Nas.setAdminPort(port);
  }
  adminUrl(): string {
    return Nas.adminUrl();
  }
  importWebDir(path: string): number {
    return Nas.importWebDir(path);
  }
  async pickFolder(): Promise<string[]> {
    return Nas.pickFolder();
  }
  openFolder(path: string): void {
    Nas.openFolder(path);
  }
}

let active: NasClient = new LocalNasClient();

/** 切换数据层实现（本地 / 远程）；调用后所有 `nas.*` 立即指向新实现。 */
export function setNasClient(client: NasClient) {
  active = client;
}

/** 当前激活的数据层实现。 */
export function getNasClient(): NasClient {
  return active;
}

/** 供 UI 使用的稳定代理：所有方法转发到当前实现。 */
export const nas: NasClient = {
  restore: () => active.restore(),
  config: () => active.config(),
  setFtp: (v) => active.setFtp(v),
  setMdns: (v) => active.setMdns(v),
  pollEvents: () => active.pollEvents(),
  refreshDiscovery: () => active.refreshDiscovery(),
  ftpsInfo: () => active.ftpsInfo(),
  setFtps: (v) => active.setFtps(v),
  primaryIp: () => active.primaryIp(),
  interfaces: () => active.interfaces(),
  setBackgroundMode: (v) => active.setBackgroundMode(v),
  androidStorageStatus: () => active.androidStorageStatus(),
  openAndroidStorageSettings: () => active.openAndroidStorageSettings(),
  listAndroidDirectories: (p) => active.listAndroidDirectories(p),
  listDir: (p) => active.listDir(p),
  listDirAsync: (p) => active.listDirAsync(p),
  addShareDir: (p) => active.addShareDir(p),
  removeShareDir: (p) => active.removeShareDir(p),
  setShareReadonly: (p, r) => active.setShareReadonly(p, r),
  setPassword: (u, p) => active.setPassword(u, p),
  setZtNetwork: (id) => active.setZtNetwork(id),
  ztStatus: () => active.ztStatus(),
  setSmb: (v) => active.setSmb(v),
  setSmbPort: (p) => active.setSmbPort(p),
  setSmbTempAccount: (v) => active.setSmbTempAccount(v),
  cleanupSmbAccountOnQuit: () => active.cleanupSmbAccountOnQuit(),
  elevateAndEnableSmb: () => active.elevateAndEnableSmb(),
  smbStatus: () => active.smbStatus(),
  setWebdav: (v) => active.setWebdav(v),
  setWebdavPort: (p) => active.setWebdavPort(p),
  setAdmin: (v) => active.setAdmin(v),
  setAdminPort: (p) => active.setAdminPort(p),
  adminUrl: () => active.adminUrl(),
  importWebDir: (p) => active.importWebDir(p),
  pickFolder: () => active.pickFolder(),
  openFolder: (p) => active.openFolder(p),
};
