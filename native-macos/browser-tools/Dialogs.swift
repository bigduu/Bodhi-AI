import AppKit
import UniformTypeIdentifiers

struct BrowserDialogs {
  let language: String

  private func label(_ zh: String, _ en: String, _ tw: String, _ ja: String, _ fr: String, _ hi: String) -> String {
    switch language {
    case "zh-CN": return zh
    case "zh-TW": return tw
    case "ja-JP": return ja
    case "fr-FR": return fr
    case "hi-IN": return hi
    default: return en
    }
  }

  private func activate() {
    let app = NSApplication.shared
    app.setActivationPolicy(.accessory)
    if #available(macOS 14, *) { app.activate() } else { app.activate(ignoringOtherApps: true) }
  }

  func choose(folder: Bool) throws -> String {
    activate()
    let picker = NSOpenPanel()
    picker.canChooseFiles = !folder
    picker.canChooseDirectories = folder
    picker.canCreateDirectories = false
    picker.allowsMultipleSelection = false
    picker.resolvesAliases = false
    picker.allowsOtherFileTypes = false
    if folder {
      picker.message = label(
        "选择已解压的 Manifest V3 扩展文件夹", "Choose an unpacked Manifest V3 extension folder",
        "選取已解壓縮的 Manifest V3 擴充功能資料夾", "展開済みの Manifest V3 拡張機能のフォルダを選択してください",
        "Choisissez le dossier décompressé de l’extension Manifest V3", "अनपैक किए गए Manifest V3 एक्सटेंशन का फ़ोल्डर चुनें")
    } else {
      picker.allowedContentTypes = [.json]
      picker.message = label(
        "选择当前站点的 Cookie JSON 数组", "Select a JSON array of cookies for this site",
        "選取目前網站的 Cookie JSON 陣列", "このサイトの Cookie を含む JSON 配列を選択してください",
        "Choisissez un tableau JSON de cookies pour ce site", "इस साइट की कुकी वाली JSON सरणी चुनें")
    }
    guard picker.runModal() == .OK else { throw BrowserToolError.cancelled }
    guard let file = picker.url, file.isFileURL, !file.lastPathComponent.isEmpty,
      file.lastPathComponent != "/", file.lastPathComponent != "..",
      folder || file.pathExtension.lowercased() == "json",
      let canonical = realpath(file.deletingLastPathComponent().path, nil)
    else { throw BrowserToolError.invalid }
    // Resolve the parent once for the system's /var and /tmp aliases. The
    // selected item itself is always opened with O_NOFOLLOW_ANY.
    defer { free(canonical) }
    return String(cString: canonical) + "/" + file.lastPathComponent
  }

  func confirm(_ intent: Confirmation) -> Bool {
    activate()
    let alert = NSAlert()
    alert.alertStyle = .warning
    let action: String
    switch intent {
    case let .cookies(count, origin):
      action = label("导入", "Import", "匯入", "読み込む", "Importer", "आयात करें")
      alert.messageText = label(
        "将 \(count) 个 Cookie 导入 \(origin)？",
        "Import \(count) cookie(s) for \(origin)?",
        "要將 \(count) 個 Cookie 匯入 \(origin) 嗎？",
        "\(origin) に Cookie を \(count) 件読み込みますか？",
        "Importer \(count) cookie(s) pour \(origin) ?",
        "\(origin) के लिए \(count) कुकी आयात करें?")
      alert.informativeText = label(
        "这可能替换该站点的登录状态。使用此共享账户的所有聊天和 Agent 均可在该主机上使用该状态。仅导入你信任的文件。",
        "This may replace the sign-in for this host. Every chat and agent using this shared account can use that sign-in. Only import a file you trust.",
        "這可能會取代網站的登入狀態。使用這個共用帳戶的所有對話和代理程式都能使用該登入狀態。請只匯入你信任的檔案。",
        "このサイトのログイン状態が置き換わる可能性があります。共有アカウントを使うすべてのチャットとエージェントがこのログインを利用できます。信頼できるファイルだけを読み込んでください。",
        "La connexion à ce site peut être remplacée. Toutes les conversations et tous les agents utilisant ce compte partagé pourront s’en servir. Importez uniquement un fichier de confiance.",
        "इस साइट की मौजूदा साइन-इन स्थिति बदल सकती है। इस साझा खाते की सभी चैट और एजेंट उसी साइन-इन का उपयोग कर सकेंगे। केवल विश्वसनीय फ़ाइल आयात करें।")
    case let .install(name, version, grants):
      action = label("安装", "Install", "安裝", "インストール", "Installer", "इंस्टॉल करें")
      alert.messageText = label(
        "安装本地扩展「\(name)」\(version)？", "Install local extension “\(name)” \(version)?",
        "要安裝本機擴充功能「\(name)」\(version) 嗎？", "ローカル拡張機能「\(name)」\(version) をインストールしますか？",
        "Installer l’extension locale « \(name) » \(version) ?", "स्थानीय एक्सटेंशन “\(name)” \(version) इंस्टॉल करें?")
      let heading = label(
        "权限及站点", "Permissions and sites", "權限與網站", "権限とサイト", "Autorisations et sites", "अनुमतियाँ और साइटें")
      let notice = label(
        "扩展可能读取或修改共享账户中匹配页面的数据，影响所有使用此账户的聊天和 Agent。仅安装你已审核的代码。重启 Bamboo 后生效。",
        "This extension may read or change matching pages in every chat and agent using this shared account. Only install code you have reviewed. Restart Bamboo to apply.",
        "擴充功能可能讀取或修改符合條件的頁面，影響使用此共用帳戶的所有對話和代理程式。請只安裝你已審核的程式碼。重新啟動 Bamboo 後生效。",
        "この拡張機能は、共有アカウントを使うすべてのチャットとエージェントで、対象ページのデータを読み取ったり変更したりできます。確認済みのコードのみインストールしてください。Bamboo の再起動後に適用されます。",
        "Cette extension pourra lire ou modifier les pages concernées pour toutes les conversations et tous les agents utilisant ce compte partagé. Installez uniquement du code que vous avez vérifié. Redémarrez Bamboo pour appliquer la modification.",
        "यह एक्सटेंशन साझा खाते की सभी चैट और एजेंटों के लिए मेल खाने वाले पेज पढ़ या बदल सकता है। केवल वही कोड इंस्टॉल करें जिसकी आपने जाँच की है। बदलाव लागू करने के लिए Bamboo फिर शुरू करें।")
      alert.informativeText = heading + "\n" + grants + "\n\n" + notice
    case let .remove(name, version):
      action = label("移除", "Remove", "移除", "削除", "Supprimer", "हटाएँ")
      alert.messageText = label(
        "从共享账户移除「\(name)」\(version)？", "Remove “\(name)” \(version) from the shared account?",
        "要從共用帳戶移除「\(name)」\(version) 嗎？", "共有アカウントから「\(name)」\(version) を削除しますか？",
        "Supprimer « \(name) » \(version) du compte partagé ?", "साझा खाते से “\(name)” \(version) हटाएँ?")
      alert.informativeText = label(
        "重启 Bamboo 后完全停用此扩展。", "Restart Bamboo to fully disable the extension.",
        "重新啟動 Bamboo 後會完全停用此擴充功能。", "Bamboo を再起動すると拡張機能が完全に無効になります。",
        "Redémarrez Bamboo pour désactiver complètement l’extension.", "एक्सटेंशन पूरी तरह बंद करने के लिए Bamboo फिर शुरू करें।")
    }
    // An accidental Return must never approve the transfer.
    alert.addButton(withTitle: action).keyEquivalent = ""
    alert.addButton(withTitle: label("取消", "Cancel", "取消", "キャンセル", "Annuler", "रद्द करें")).keyEquivalent = "\u{1b}"
    alert.window.defaultButtonCell = nil
    return alert.runModal() == .alertFirstButtonReturn
  }
}
