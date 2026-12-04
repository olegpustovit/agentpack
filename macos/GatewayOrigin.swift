import Foundation

struct GatewayOrigin {
    let url: URL

    init?(_ output: String) {
        let address = output.trimmingCharacters(in: .newlines)
        guard let url = URL(string: address),
              url.scheme == "http", url.host == "127.0.0.1",
              url.user == nil, url.password == nil,
              let port = url.port, (1...65535).contains(port),
              address == "http://127.0.0.1:\(port)" else { return nil }
        self.url = url
    }

    func contains(_ url: URL) -> Bool {
        url.scheme == "http" && url.host == "127.0.0.1" && url.port == self.url.port
            && url.user == nil && url.password == nil
    }

    static func canOpenInBrowser(_ url: URL) -> Bool {
        (url.scheme == "https" || url.scheme == "http") && url.host?.isEmpty == false
            && url.user == nil && url.password == nil
    }
}
