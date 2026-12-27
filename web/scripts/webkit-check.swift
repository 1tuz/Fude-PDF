// macOS integration test. Start Vite first. Run from web/, no external tools required.
import AppKit
import WebKit
let app = NSApplication.shared
let args = CommandLine.arguments
let width = Int(args.dropFirst().first ?? "1440")!
let base = args.count > 2 && args[2].hasPrefix("https://") ? args[2] : "http://127.0.0.1:" + (args.count > 2 ? args[2] : "5173")
let size = NSSize(width: width, height: width == 390 ? 844 : 900)
let config = WKWebViewConfiguration()
config.websiteDataStore = .nonPersistent()
let denied = args.contains("deny")
let offline = args.contains("offline")
let setup = """
window.testErrors=[];
window.offlineTest = \(offline);
window.denied = \(denied);
if(window.denied)Object.defineProperty(window,"localStorage",{get(){throw new Error("storage denied")}});

window.addEventListener("error", event=>{if(event.message)testErrors.push(event.message+" at "+event.filename+":"+event.lineno)});
window.addEventListener("unhandledrejection",event=>testErrors.push(String(event.reason)));
window.addEventListener("securitypolicyviolation",event=>testErrors.push("CSP "+event.blockedURI));
"""
config.userContentController.addUserScript(WKUserScript(source:setup,injectionTime:.atDocumentStart,forMainFrameOnly:true))
let web = WKWebView(frame:NSRect(origin:.zero,size:size),configuration:config)
let window = NSWindow(contentRect: web.frame,styleMask:.borderless, backing:.buffered,defer:false)
window.contentView = web
window.isReleasedWhenClosed = false
window.ignoresMouseEvents = true
window.alphaValue = 0.001
window.orderBack(nil)
func fail(_ message: String) -> Never { print(message); exit(1) }
func snapshot(_ state:String) {
    let conf = WKSnapshotConfiguration()
    conf.snapshotWidth = NSNumber(value:width)
    web.takeSnapshot(with:conf) { image,error in
        guard let img = image, let data = img.tiffRepresentation, let rep = NSBitmapImageRep(data:data) else { fail("snapshot failed") }
        try? FileManager.default.createDirectory(atPath:"../tests/screens/actual",withIntermediateDirectories:true)
        let url = URL(fileURLWithPath:"../tests/screens/actual/\(width)-\(state).png")
        try! rep.representation(using:.png,properties:[:])!.write(to:url)
        web.evaluateJavaScript("window.snapshotDone=true")
    }
}
final class Test: NSObject, WKNavigationDelegate, WKScriptMessageHandler {
    func userContentController(_ content: WKUserContentController,didReceive message:WKScriptMessage){
        guard let msg = message.body as? String else { return }
        if msg == "light" || msg == "sign" || msg == "dark" { snapshot(msg) }
        else { print(msg); fflush(stdout) }
    }
    func webView(_ view:WKWebView,didFinish navigation:WKNavigation!) {
        let js = try! String(contentsOfFile:args.contains("geometry") ? "scripts/geometry-check.js" : "scripts/browser-check.js",encoding:.utf8)
        web.callAsyncJavaScript("return await (window.checkRunning = (async () => {\n" + js + "\n})());",arguments:["TEST_FIXTURES":URL(fileURLWithPath:"../tests/fixtures").standardizedFileURL.path],in:nil,in:.page) { result in
            switch result {
            case .success(let value):
                if String(describing:value) == "restart" {
                    if offline {
                        print("READY FOR OFFLINE"); fflush(stdout)
                        DispatchQueue.main.asyncAfter(deadline:.now()+1.0){web.reload()}
                    } else {web.reload()}
                    return
                }
                print(value); exit(0)
            case .failure(let error): fail("JS: \(error as NSError)")
            }
        }
    }
}
let test = Test()
web.navigationDelegate = test
config.userContentController.add(test,name:"test")
web.load(URLRequest(url:URL(string:base)!))
DispatchQueue.main.asyncAfter(deadline:.now()+90){ fail("test timeout") }
app.run()
