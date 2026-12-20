/*
 * 轻络（AirLoom）官网集中配置
 * ------------------------------------------------------------------
 * 发布新版本时，只需修改本文件：
 *   1. version                 当前版本号
 *   2. repoUrl / releasesUrl   GitHub 仓库与 Releases 地址占位
 *   3. downloads[]             三个下载渠道的直链与体积
 *   4. changelog[]             版本更新日志
 *
 * 说明：
 *   - 仓库地址与下载直链当前使用 `your-org` 占位；未替换前页面会拦截跳转并给出提示。
 *   - 体积取自仓库本地构建产物（v0.1.0），重新出包后请同步更新。
 */
window.AIRLOOM_CONFIG = {
  version: "0.1.0",
  repoUrl: "https://github.com/your-org/airloom",
  releasesUrl: "https://github.com/your-org/airloom/releases",
  requirements: {
    windows: "Windows 10/11 64 位",
    android: "Android 10+"
  },
  downloads: [
    {
      id: "windows-installer",
      platform: "windows",
      name: "Windows · Setup",
      badge: "推荐",
      description: "标准安装向导，自动创建快捷方式，并配置防火墙入站规则。",
      fileName: "AirLoom_0.1.0_x64-setup.exe",
      url: "https://github.com/your-org/airloom/releases/download/v0.1.0/AirLoom_0.1.0_x64-setup.exe",
      size: "5.89 MB"
    },
    {
      id: "windows-portable",
      platform: "windows",
      name: "Windows · Standalone",
      badge: "",
      description: "免安装，单文件直接运行 AirLoom.exe，适合随身携带。",
      fileName: "AirLoom.exe",
      url: "https://github.com/your-org/airloom/releases/download/v0.1.0/AirLoom.exe",
      size: "21.82 MB"
    },
    {
      id: "android-apk",
      platform: "android",
      name: "Android · APK",
      badge: "",
      description: "适用于 Android 10+ arm64 设备，扫码或输入配对码即可连接。",
      fileName: "app-release.apk",
      url: "https://github.com/your-org/airloom/releases/download/v0.1.0/app-release.apk",
      size: "23.37 MB"
    }
  ],
  changelog: [
    {
      version: "0.1.0",
      title: "首个公开版本",
      changes: [
        "Windows 桌面端与 Android 端同步发布",
        "连接架构：局域网直连、iroh 远程 P2P 直连与加密中继兜底自动择优，蓝牙 / Wi-Fi Direct 作为近场辅助",
        "剪贴板同步与通知转发，离线队列最多保留 200 条",
        "文件与图片传输：512 KiB 分块校验、断点续传，全程端到端加密",
        "Android 端零常驻通知，由标准系统组件协作维持后台连接"
      ]
    }
  ]
};
