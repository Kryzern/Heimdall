//! Text for the settings page and its entry points.

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize)]
pub enum Locale {
    #[serde(rename = "zh-CN")]
    Chinese,
    #[default]
    #[serde(rename = "en", other)]
    English,
}

impl Locale {
    pub fn name(self) -> &'static str {
        match self {
            Self::English => "English",
            Self::Chinese => "简体中文",
        }
    }

    pub fn next(self) -> Self {
        match self {
            Self::English => Self::Chinese,
            Self::Chinese => Self::English,
        }
    }

    pub fn format(self, message: Text, value: &str) -> String {
        self.text(message).replacen("{}", value, 1)
    }
}

macro_rules! catalog {
    ($($key:ident => $en:literal, $zh:literal;)*) => {
        #[derive(Clone, Copy)]
        pub enum Text { $($key),* }

        impl Locale {
            pub fn text(self, message: Text) -> &'static str {
                match message {
                    $(Text::$key => match self { Self::English => $en, Self::Chinese => $zh },)*
                }
            }
        }
    };
}

catalog! {
    Settings => "Settings", "设置";
    SettingsHeader => "SETTINGS", "设置";
    FilterSettings => "Filter settings", "筛选设置";
    SearchPlaceholder => "Search apps, files and settings", "搜索应用、文件和设置";
    SearchWindows => "Windows", "窗口";
    SearchBrowse => "Browse", "浏览";
    SearchTips => "Tips", "使用提示";
    SearchIndexing => "Indexing…", "正在建立索引…";
    SearchTipHint => "? for tips", "输入 ? 查看提示";
    SettingsCommand => "Heimdall: Settings", "Heimdall：设置";
    SettingsTip => "Heimdall settings", "Heimdall 设置";
    SettingsTipDetail => "Change the hotkey, theme, shadow and more", "更改热键、主题、阴影等设置";
    OpenLauncher => "Open Heimdall", "打开 Heimdall";
    QuitLauncher => "Quit Heimdall", "退出 Heimdall";
    Language => "Language", "语言";
    LanguageDetail => "Switch between English and Simplified Chinese", "在英语和简体中文之间切换";
    Hotkey => "Hotkey", "热键";
    HotkeyDetail => "Open Heimdall. Tap Win alone or press Ctrl twice", "设置打开 Heimdall 的热键，支持单击 Win 或双击 Ctrl";
    HotkeyRecord => "Press the new shortcut now. Esc cancels.", "请按下新热键，按 Esc 取消。";
    HotkeyInUse => "{} is already used by another app. Press Enter to try another.", "{} 已被其他应用占用。按 Enter 可重新设置。";
    HotkeyModifier => "Add Ctrl, Alt, Shift or Win to that key.", "请与 Ctrl、Alt、Shift 或 Win 组合使用。";
    DoubleCtrl => "Double Ctrl", "双击 Ctrl";
    Autostart => "Start with Windows", "开机自启";
    AutostartDetail => "Open in the background when you sign in", "登录 Windows 时在后台启动";
    Tray => "Tray icon", "托盘图标";
    TrayDetail => "Show Heimdall in the notification area", "在任务栏通知区域显示 Heimdall";
    Theme => "Theme", "主题";
    ThemeDetail => "System, dark or light", "跟随系统、深色或浅色";
    Glass => "Glass", "玻璃效果";
    GlassDetail => "Liquid, auto (follow Windows transparency) or solid", "液态玻璃、自动（跟随 Windows 透明效果）或不透明";
    Shadow => "Shadow", "阴影";
    ShadowDetail => "Normal, soft or off", "标准、柔和或关闭";
    Corners => "Corners", "窗口边角";
    CornersDetail => "Round, Windows (like Windows 11) or square", "圆角、Windows 11 样式或直角";
    Animations => "Animations", "动画";
    AnimationsDetail => "Turn off to make everything appear instantly", "关闭后界面变化立即显示";
    Recent => "Recent items", "最近使用";
    RecentDetail => "Show recent files when the search box is empty", "搜索框为空时显示最近使用的文件";
    RecentRows => "Recent items shown", "最近使用的显示数量";
    RecentRowsDetail => "Pinned and recent items listed before you type", "搜索框为空时显示的固定项和最近使用项数量";
    SearchRows => "Search results shown", "搜索结果的显示数量";
    SearchRowsDetail => "Results listed at once while searching; scroll for more", "设置同时显示的搜索结果数量，滚动可查看更多";
    ClearOnClose => "Clear search on close", "关闭时清空搜索";
    ClearOnCloseDetail => "Open with an empty search box every time", "每次打开时使用空白搜索框";
    CloseOnCopy => "Close after copying a path", "复制路径后关闭";
    CloseOnCopyDetail => "Ctrl+C or Copy path closes Heimdall so you can paste right away", "按 Ctrl+C 或选择复制路径后关闭窗口，方便直接粘贴";
    GameMode => "Game mode", "游戏模式";
    GameModeDetail => "Release the hotkey while a fullscreen game has focus", "全屏游戏获得焦点时暂停响应热键";
    Updates => "Updates", "更新";
    UpdateChecking => "Checking for a new version…", "正在检查新版本…";
    UpdateLatest => "Heimdall {} is the latest version", "Heimdall {} 已是最新版本";
    UpdateFailed => "Couldn't reach GitHub to check for updates", "无法连接 GitHub 检查更新";
    UpdateIdle => "Install new versions automatically, only offer them, or don't check", "自动安装、仅通知或关闭更新";
    UpdateScoop => "{} is out: run scoop update heimdall", "{} 已发布，请运行 scoop update heimdall";
    UpdatePortable => "{} is out: Enter opens its download page", "{} 已发布，按 Enter 打开下载页面";
    UpdateDownloading => "Downloading {}…", "正在下载 {}…";
    UpdateReady => "Downloaded: Enter installs it and restarts Heimdall", "下载完成，按 Enter 安装并重启 Heimdall";
    UpdateInstall => "Enter downloads and installs it", "按 Enter 下载并安装";
    CheckUpdatesCommand => "Heimdall: Check for updates", "Heimdall：检查更新";
    ClearRecent => "Clear recent items", "清空最近使用";
    ClearRecentDetail => "Forget recently opened files and folders. Pinned items stay", "清除最近打开的文件和文件夹记录，保留固定项";
    OpenConfig => "Open config file", "打开配置文件";
    OpenConfigDetail => "Width, excluded folders, web searches and more", "设置窗口宽度、排除文件夹、网页搜索等";
    OpenConfigCommand => "Heimdall: Open config file", "Heimdall：打开配置文件";
    On => "On", "开启";
    Off => "Off", "关闭";
    System => "System", "跟随系统";
    Dark => "Dark", "深色";
    Light => "Light", "浅色";
    Liquid => "Liquid", "液态玻璃";
    Auto => "Auto", "自动";
    Solid => "Solid", "不透明";
    Normal => "Normal", "标准";
    Soft => "Soft", "柔和";
    Round => "Round", "圆角";
    Windows => "Windows", "Windows 样式";
    Square => "Square", "直角";
    Notify => "Notify", "仅通知";
    Clear => "Clear", "清空";
    Empty => "Empty", "无记录";
    Run => "Run", "执行";
}

pub fn setting_value(locale: Locale, value: &str) -> String {
    use Text::*;
    let message = match value.to_ascii_lowercase().as_str() {
        "off" => Off,
        "system" => System,
        "dark" => Dark,
        "light" => Light,
        "liquid" => Liquid,
        "auto" => Auto,
        "solid" => Solid,
        "normal" => Normal,
        "soft" => Soft,
        "round" => Round,
        "windows" => Windows,
        "square" => Square,
        "notify" => Notify,
        _ => return value.to_string(),
    };
    locale.text(message).into()
}
