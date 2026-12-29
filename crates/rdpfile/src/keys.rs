//! Known `.rdp` keys: those mstsc writes and those documented for RDS clients.
//!
//! The table is used for validation, the editor UI and `--help`. Unknown keys are
//! still preserved by [`crate::RdpFile`].

use crate::ValueType::{self, *};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Category {
    Connection,
    Session,
    Display,
    Experience,
    Devices,
    Gateway,
    RemoteApp,
    Security,
}

#[derive(Debug, Clone, Copy)]
pub struct KeyInfo {
    pub name: &'static str,
    pub ty: ValueType,
    pub category: Category,
    pub doc: &'static str,
}

/// Shorthand constructor for the table below.
const fn k(name: &'static str, ty: ValueType, category: Category, doc: &'static str) -> KeyInfo {
    KeyInfo { name, ty, category, doc }
}

use Category::*;

pub const KNOWN_KEYS: &[KeyInfo] = &[
    // Connection
    k("full address", Str, Connection, "Remote computer name or IP, optional :port"),
    k("alternate full address", Str, Connection, "Alternate address used for the connection"),
    k("server port", Int, Connection, "Port (legacy; prefer host:port in full address)"),
    k("username", Str, Connection, "User name (DOMAIN\\user or user@domain)"),
    k("domain", Str, Connection, "Logon domain"),
    k("loadbalanceinfo", Str, Connection, "Load balancing cookie for RD Connection Broker"),
    k("kdcproxyname", Str, Connection, "KDC proxy server for Kerberos"),
    k("autoreconnection enabled", Int, Connection, "Reconnect automatically when the connection drops"),
    k("autoreconnect max retries", Int, Connection, "Maximum automatic reconnect attempts"),
    k("prompt for credentials", Int, Connection, "Always prompt for credentials"),
    k("promptcredentialonce", Int, Connection, "Reuse gateway credentials for the host"),
    k("enablerdsaadauth", Int, Security, "Use Microsoft Entra ID (AAD) authentication"),
    k("targetisaadjoined", Int, Security, "Target is Entra ID joined"),
    // Security
    k("authentication level", Int, Security, "0 connect on failure, 1 refuse, 2 warn"),
    k("enablecredsspsupport", Int, Security, "Use CredSSP (NLA)"),
    k("negotiate security layer", Int, Security, "Negotiate the security layer"),
    k("disableconnectionsharing", Int, Security, "Never share a RemoteApp session with another program"),
    k("restricted administrative mode", Int, Security, "Connect in Restricted Admin mode"),
    k("redirectedauthentication", Int, Security, "Remote Credential Guard"),
    k("administrative session", Int, Security, "Connect to the console/admin session"),
    k("public mode", Int, Security, "Do not cache credentials or bitmaps"),
    k("signature", Str, Security, "Signature of the signed scope (base64 PKCS#7)"),
    k("signscope", Str, Security, "Comma-separated list of signed keys"),
    // Session
    k("alternate shell", Str, Session, "Program started instead of the shell"),
    k("shell working directory", Str, Session, "Working directory of the alternate shell"),
    k("keyboardhook", Int, Session, "Windows key combos: 0 local, 1 remote, 2 remote in fullscreen"),
    k("audiomode", Int, Session, "Audio: 0 play here, 1 play on remote, 2 do not play"),
    k("audiocapturemode", Int, Session, "Redirect microphone"),
    k("audioqualitymode", Int, Session, "0 dynamic, 1 medium, 2 high"),
    k("videoplaybackmode", Int, Session, "Efficient multimedia streaming"),
    k("remoteappmousemoveinject", Int, Session, "Inject mouse moves into RemoteApp"),
    // Display
    k("screen mode id", Int, Display, "1 windowed, 2 fullscreen"),
    k("use multimon", Int, Display, "Use all (or selected) monitors"),
    k("selectedmonitors", Str, Display, "Comma-separated monitor IDs (see mstsc /l)"),
    k("span monitors", Int, Display, "Span the desktop across monitors as one"),
    k("desktopwidth", Int, Display, "Desktop width in pixels"),
    k("desktopheight", Int, Display, "Desktop height in pixels"),
    k("desktop size id", Int, Display, "Legacy predefined size (0-4)"),
    k("session bpp", Int, Display, "Color depth: 15, 16, 24, 32"),
    k("winposstr", Str, Display, "Window position/state (Win32 WINDOWPLACEMENT)"),
    k("smart sizing", Int, Display, "Scale the remote desktop to the window"),
    k("dynamic resolution", Int, Display, "Resize the remote desktop with the window"),
    k("desktopscalefactor", Int, Display, "Desktop scale factor percent"),
    k("devicescalefactor", Int, Display, "Device scale factor (100, 140, 180)"),
    k("maximizetocurrentdisplays", Int, Display, "Maximize to the displays the window is on"),
    k("singlemoninwindowedmode", Int, Display, "Use one monitor when windowed"),
    k("displayconnectionbar", Int, Display, "Show the connection bar in fullscreen"),
    k("pinconnectionbar", Int, Display, "Pin the connection bar"),
    // Experience
    k("connection type", Int, Experience, "1 modem .. 6 LAN, 7 auto-detect"),
    k("networkautodetect", Int, Experience, "Detect network quality automatically"),
    k("bandwidthautodetect", Int, Experience, "Detect bandwidth automatically"),
    k("compression", Int, Experience, "Bulk compression"),
    k("bitmapcachepersistenable", Int, Experience, "Persistent bitmap cache"),
    k("bitmapcachesize", Int, Experience, "Bitmap cache size"),
    k("disable wallpaper", Int, Experience, "Disable desktop background"),
    k("allow font smoothing", Int, Experience, "Font smoothing (ClearType)"),
    k("allow desktop composition", Int, Experience, "Desktop composition (Aero)"),
    k("disable full window drag", Int, Experience, "Hide window contents while dragging"),
    k("disable menu anims", Int, Experience, "Disable menu and window animation"),
    k("disable themes", Int, Experience, "Disable visual styles"),
    k("disable cursor setting", Int, Experience, "Disable cursor shadow/blink settings"),
    k("encode redirected video capture", Int, Experience, "Encode redirected camera video"),
    k("redirected video capture encoding quality", Int, Experience, "0 high compression .. 2 high quality"),
    // Devices
    k("redirectclipboard", Int, Devices, "Clipboard redirection"),
    k("redirectprinters", Int, Devices, "Printer redirection"),
    k("redirectcomports", Int, Devices, "Serial port redirection"),
    k("redirectsmartcards", Int, Devices, "Smart card redirection"),
    k("redirectwebauthn", Int, Devices, "WebAuthn redirection"),
    k("redirectposdevices", Int, Devices, "Point of Service device redirection"),
    k("redirectdirectx", Int, Devices, "DirectX redirection"),
    k("redirectlocation", Int, Devices, "Location redirection"),
    k("redirectdrives", Int, Devices, "Legacy: redirect all drives"),
    k("drivestoredirect", Str, Devices, "Drives to redirect (* for all, DynamicDrives)"),
    k("devicestoredirect", Str, Devices, "Plug and Play devices to redirect"),
    k("usbdevicestoredirect", Str, Devices, "USB devices to redirect (RemoteFX USB)"),
    k("camerastoredirect", Str, Devices, "Cameras to redirect (* for all)"),
    k("audioinputdevice", Str, Devices, "Preferred audio capture device"),
    k("audiooutputdevice", Str, Devices, "Preferred audio playback device"),
    // Gateway
    k("gatewayhostname", Str, Gateway, "RD Gateway server"),
    k("gatewayusagemethod", Int, Gateway, "0 never, 1 always, 2 if direct fails, 3 default, 4 never+bypass"),
    k("gatewaycredentialssource", Int, Gateway, "0 NTLM, 1 smartcard, 2 local, 3 basic, 4 ask, 5 cookie"),
    k("gatewayprofileusagemethod", Int, Gateway, "0 default profile, 1 explicit settings"),
    k("gatewaybrokeringtype", Int, Gateway, "Gateway brokering type"),
    k("gatewayaccesstoken", Str, Gateway, "Gateway access token"),
    k("use redirection server name", Int, Gateway, "Use the redirection server name"),
    // RemoteApp
    k("remoteapplicationmode", Int, RemoteApp, "Start a RemoteApp instead of a desktop"),
    k("remoteapplicationname", Str, RemoteApp, "Display name of the RemoteApp"),
    k("remoteapplicationprogram", Str, RemoteApp, "Alias or path of the RemoteApp program"),
    k("remoteapplicationcmdline", Str, RemoteApp, "Command-line parameters"),
    k("remoteapplicationexpandcmdline", Int, RemoteApp, "Expand env vars in the command line on the server"),
    k("remoteapplicationexpandworkingdir", Int, RemoteApp, "Expand env vars in the working dir on the server"),
    k("remoteapplicationfile", Str, RemoteApp, "File to open in the RemoteApp"),
    k("remoteapplicationicon", Str, RemoteApp, "Icon file for the RemoteApp"),
    k("remoteapplicationfileextensions", Str, RemoteApp, "File associations of the RemoteApp"),
    k("disableremoteappcapscheck", Int, RemoteApp, "Skip the RemoteApp capability check"),
    k("workspace id", Str, RemoteApp, "RD Web workspace identifier"),
];

/// Look up a known key (case-insensitive).
pub fn lookup(name: &str) -> Option<&'static KeyInfo> {
    KNOWN_KEYS.iter().find(|k| k.name.eq_ignore_ascii_case(name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_duplicate_keys() {
        let mut names: Vec<_> = KNOWN_KEYS.iter().map(|k| k.name.to_ascii_lowercase()).collect();
        names.sort();
        let len = names.len();
        names.dedup();
        assert_eq!(len, names.len());
    }

    #[test]
    fn lookup_is_case_insensitive() {
        assert_eq!(lookup("Full Address").unwrap().ty, Str);
        assert!(lookup("nonexistent").is_none());
    }
}
