// swift-tools-version: 6.0
import PackageDescription

let package = Package(
    name: "sync-bench",
    platforms: [.macOS(.v15)],
    dependencies: [.package(path: "../../apple/TangentKit")],
    targets: [.executableTarget(name: "sync-bench", dependencies: ["TangentKit"])]
)
