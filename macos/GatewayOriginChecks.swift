import Foundation

@main
struct GatewayOriginChecks {
    static func main() {
        let origin = GatewayOrigin("http://127.0.0.1:7420\n")!
        precondition(origin.url.absoluteString == "http://127.0.0.1:7420")
        for invalid in ["http://127.0.0.1", "https://127.0.0.1:7420", "http://127.0.0.1:0",
                        "http://127.0.0.1:65536", "http://127.0.0.1:7420/path", "http://127.0.0.1:7420?",
                        "http://127.0.0.1:7420#test", "http://localhost:7420", "http://[::1]:7420",
                        "http://user@127.0.0.1:7420", "http://127.0.0.1:7420@wrong.example/",
                        "http://127.0.0.1:7420\nextra output\n", "http://127.0.0.1.example:7420"] {
            precondition(GatewayOrigin(invalid) == nil, invalid)
        }
        precondition(origin.contains(URL(string: "http://127.0.0.1:7420/sessions?tab=all#chat")!))
        for other in ["http://127.0.0.1:7421", "http://localhost:7420", "https://127.0.0.1:7420",
                      "http://user@127.0.0.1:7420", "https://login.example", "data:text/html,page"] {
            precondition(!origin.contains(URL(string: other)!), other)
        }
        precondition(GatewayOrigin.canOpenInBrowser(URL(string: "https://login.example/authorize")!))
        for blocked in ["https://user:pass@login.example", "file:///etc/hosts", "about:blank", "javascript:void(0)"] {
            precondition(!GatewayOrigin.canOpenInBrowser(URL(string: blocked)!), blocked)
        }
    }
}
