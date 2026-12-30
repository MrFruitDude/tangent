#if os(macOS)
import AppKit
import WebKit
import TangentKit

/// Draws Mermaid diagrams (EDIT-12) with the Mermaid library bundled in the app
/// (`Resources/Mermaid/mermaid.min.js`, 11.4.1, MIT), so every diagram type Mermaid knows renders:
/// flowcharts, sequence, class, state, entity-relationship, Gantt, pie,
/// journey, Git graphs, mind maps, timelines, quadrant, XY, Sankey, requirement, C4, block,
/// packet, kanban and architecture diagrams.
///
/// One hidden web view, never in a window, loads the library from the app bundle. It is not
/// allowed to load anything from the network (a content rule blocks every http, https, ws and
/// ftp address, and navigation away from the page is refused), and Mermaid runs with
/// `securityLevel: "strict"`, so diagram text cannot carry scripts or links. Each source is
/// drawn to SVG by Mermaid and painted to a 2x PNG by WebKit itself, which the editor draws below
/// the block (`DiagramView`). Results are kept per source and appearance; editors waiting for one
/// restyle when it arrives.
@MainActor
final class MermaidRenderer: NSObject, WKNavigationDelegate {
    static let shared = MermaidRenderer()

    struct Rendered {
        var image: NSImage
        /// The diagram's own size in points.
        var size: CGSize
    }

    enum Result {
        case image(Rendered)
        /// Mermaid's message for source it cannot draw (a syntax error, an unknown type).
        case failure(String)
    }

    private(set) var results: [String: Result] = [:]
    private var queue: [(key: String, source: String, dark: Bool)] = []
    private var queued: Set<String> = []
    private var busy = false
    private var web: WKWebView?
    private var ready = false
    private var starting = false
    /// Why nothing can be drawn: the library is missing, it could not start, or the renderer
    /// could not be kept offline.
    private(set) var unavailable: String? { didSet { Self.diagramsOff = unavailable != nil } }
    /// `unavailable != nil`, readable from any thread (the styler hides diagram source only
    /// while diagrams can be drawn).
    nonisolated(unsafe) static var diagramsOff = false
    /// How many diagrams Mermaid drew in this run of the app (automation reads it).
    private(set) var renderCount = 0
    private let waiters = NSHashTable<MarkdownNSTextView>.weakObjects()
    /// Posted when a diagram was drawn or failed, for views that aren't editors.
    static let didDraw = Notification.Name("TangentMermaidDidDraw")

    static func key(_ source: String, dark: Bool) -> String { (dark ? "dark\n" : "light\n") + source }

    /// Whether diagrams are drawn for dark mode: the app window's appearance (the app can be
    /// set to light or dark apart from the system).
    static var isDark: Bool {
        let window = NSApp.mainWindow ?? NSApp.keyWindow ?? NSApp.windows.first { $0.isVisible }
        return (window?.effectiveAppearance ?? NSApp.effectiveAppearance).bestMatch(from: [.aqua, .darkAqua]) == .darkAqua
    }

    /// The kept result for a source, asking Mermaid to draw it on first sight.
    func result(_ source: String, dark: Bool) -> Result? {
        let k = Self.key(source, dark: dark)
        if let r = results[k] { return r }
        if let unavailable { return .failure(unavailable) }
        if queued.insert(k).inserted { queue.append((k, source, dark)) }
        start()
        pump()
        return nil
    }

    /// Whether anything is still being drawn.
    var isWorking: Bool { !queue.isEmpty || busy || starting }

    /// An editor showing a diagram that is not drawn yet restyles when it is.
    func wait(_ tv: MarkdownNSTextView) { waiters.add(tv) }

    private func start() {
        guard web == nil, !starting, unavailable == nil else { return }
        guard let url = Bundle.main.url(forResource: "mermaid.min", withExtension: "js"),
              let library = try? String(contentsOf: url, encoding: .utf8) else {
            unavailable = "The Mermaid library is missing from this build of Tangent."
            return
        }
        starting = true
        WKContentRuleListStore.default().compileContentRuleList(forIdentifier: "tangent-mermaid-offline", encodedContentRuleList: MermaidOffline.rules) { [weak self] list, _ in
            MainActor.assumeIsolated {
                guard let self else { return }
                // Fail closed: without the network-blocking rule no web view is made at all.
                if case .failClosed(let why) = MermaidOffline.start(blockingRuleCompiled: list != nil) { self.failClosed(why); return }
                guard let list else { return }
                let config = WKWebViewConfiguration()
                config.websiteDataStore = .nonPersistent()
                config.userContentController.add(list)
                let web = WKWebView(frame: CGRect(x: 0, y: 0, width: 1600, height: 1200), configuration: config)
                web.navigationDelegate = self
                self.web = web
                // The library inline, so the page needs no file or network access at all.
                let safe = library.replacingOccurrences(of: "</script", with: "<\\/script")
                web.loadHTMLString("<!doctype html><html><head><meta charset=utf-8><script>\(safe)</script><script>\(Self.script)</script></head><body></body></html>", baseURL: nil)
            }
        }
    }

    func webView(_ webView: WKWebView, didFinish navigation: WKNavigation!) {
        starting = false
        ready = true
        pump()
    }

    func webView(_ webView: WKWebView, didFail navigation: WKNavigation!, withError error: Error) { failToLoad(error) }
    func webView(_ webView: WKWebView, didFailProvisionalNavigation navigation: WKNavigation!, withError error: Error) { failToLoad(error) }

    private func failToLoad(_ error: Error) { failClosed("Mermaid could not start: \(error.localizedDescription)") }

    /// Nothing is drawn from now on: queued diagrams get `why`, and editors show their source
    /// (`MarkdownStyler.Style.hiddenMermaid` reads `unavailable`).
    private func failClosed(_ why: String) {
        starting = false
        unavailable = why
        for item in queue { results[item.key] = .failure(why) }
        queue = []
        queued = []
        notify()
    }

    /// Only the page itself; links in a diagram never navigate.
    func webView(_ webView: WKWebView, decidePolicyFor navigationAction: WKNavigationAction) async -> WKNavigationActionPolicy {
        navigationAction.request.url?.absoluteString == "about:blank" ? .allow : .cancel
    }

    private func pump() {
        guard ready, !busy, let web, !queue.isEmpty else { return }
        let item = queue.removeFirst()
        busy = true
        Task { @MainActor in
            var result: Result
            do {
                let answer = try await web.callAsyncJavaScript("return await tangentRender(src, dark)", arguments: ["src": item.source, "dark": item.dark], contentWorld: .page)
                result = Self.decode(answer) ?? .failure("Mermaid drew nothing for this source.")
            } catch {
                result = .failure(Self.message(error))
            }
            if case .image = result { renderCount += 1 }
            results[item.key] = result
            queued.remove(item.key)
            busy = false
            notify()
            pump()
        }
    }

    private func notify() {
        let editors = waiters.allObjects
        waiters.removeAllObjects()
        // Restyle (the diagram's room below its block changes) and let the editor's frame grow.
        for tv in editors {
            tv.restyle()
            tv.controller?.mediaVersion += 1
        }
        NotificationCenter.default.post(name: Self.didDraw, object: nil)
    }

    private static func decode(_ answer: Any?) -> Result? {
        guard let d = answer as? [String: Any] else { return nil }
        if let e = d["error"] as? String { return .failure(e) }
        guard let png = d["png"] as? String, let comma = png.firstIndex(of: ","),
              let data = Data(base64Encoded: String(png[png.index(after: comma)...])), let image = NSImage(data: data),
              let w = (d["w"] as? NSNumber)?.doubleValue, let h = (d["h"] as? NSNumber)?.doubleValue, w > 0, h > 0 else { return nil }
        image.size = CGSize(width: w, height: h)
        return .image(Rendered(image: image, size: CGSize(width: w, height: h)))
    }

    /// Mermaid's own words for a syntax error, without WebKit's wrapping.
    private static func message(_ error: Error) -> String {
        let ns = error as NSError
        let raw = (ns.userInfo["WKJavaScriptExceptionMessage"] as? String) ?? ns.localizedDescription
        return raw.replacingOccurrences(of: "Error: ", with: "").components(separatedBy: .newlines).prefix(3).joined(separator: " ")
    }

    /// Renders one source: Mermaid draws SVG, which WebKit paints onto a canvas at 2x (at most
    /// 4096 pixels on a side). Labels are SVG text (`htmlLabels: false`) so the painted image
    /// carries them.
    static let script = #"""
    let tangentCount = 0;
    async function tangentRender(src, dark) {
      const ink = dark ? '#C9C9CF' : '#3A3A40';
      mermaid.initialize({
        startOnLoad: false, securityLevel: 'strict', theme: dark ? 'dark' : 'neutral', htmlLabels: false,
        flowchart: { htmlLabels: false }, class: { htmlLabels: false }, state: { htmlLabels: false },
        fontFamily: '-apple-system, BlinkMacSystemFont, "Helvetica Neue", sans-serif',
        themeVariables: { fontFamily: '-apple-system, BlinkMacSystemFont, "Helvetica Neue", sans-serif', fontSize: '14px',
          // Bars and lines in Tangent's colours: the neutral theme's are almost the page's own.
          xyChart: { backgroundColor: 'transparent', titleColor: ink, xAxisLabelColor: ink, xAxisTitleColor: ink, xAxisTickColor: ink, xAxisLineColor: ink,
            yAxisLabelColor: ink, yAxisTitleColor: ink, yAxisTickColor: ink, yAxisLineColor: ink, plotColorPalette: dark ? '#E85A8F,#6FA0EE,#4CB782,#D9A441,#A78BFA' : '#D61D63,#3E7BD9,#2F9E6E,#C98A1B,#8E6CEF' } }
      });
      const id = 'tng' + (++tangentCount);
      try {
        await mermaid.parse(src);
      } catch (e) {
        return { error: String((e && e.message) || e).split('\n').slice(0, 3).join(' ') };
      }
      let svg;
      try {
        svg = (await mermaid.render(id, src)).svg;
      } finally {
        document.querySelectorAll('[id^="d' + id + '"], #' + id).forEach(n => n.remove());
      }
      const host = document.createElement('div');
      host.innerHTML = svg;
      document.body.appendChild(host);
      const root = host.querySelector('svg');
      const box = root.viewBox && root.viewBox.baseVal;
      const w = Math.ceil(box && box.width ? box.width : root.getBBox().width);
      const h = Math.ceil(box && box.height ? box.height : root.getBBox().height);
      root.setAttribute('width', w);
      root.setAttribute('height', h);
      root.removeAttribute('style');
      const text = new XMLSerializer().serializeToString(root);
      host.remove();
      const img = new Image();
      await new Promise((ok, bad) => {
        img.onload = ok;
        img.onerror = () => bad(new Error('The diagram could not be painted.'));
        img.src = 'data:image/svg+xml;base64,' + btoa(unescape(encodeURIComponent(text)));
      });
      const scale = Math.min(2, 4096 / Math.max(w, h));
      const canvas = document.createElement('canvas');
      canvas.width = Math.max(1, Math.round(w * scale));
      canvas.height = Math.max(1, Math.round(h * scale));
      const g = canvas.getContext('2d');
      g.scale(scale, scale);
      g.drawImage(img, 0, 0, w, h);
      return { png: canvas.toDataURL('image/png'), w, h };
    }
    """#
}
#endif
