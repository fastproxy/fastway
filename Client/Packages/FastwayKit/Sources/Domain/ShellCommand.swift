public enum ShellCommand {
    public static func proxy(port: Int) -> String {
        let host = "127.0.0.1:\(port)"
        return "export http_proxy=http://\(host) https_proxy=http://\(host) all_proxy=socks5h://\(host)"
    }
}
