// swift-tools-version: 6.0
import PackageDescription

let package = Package(
    name: "TangentKit",
    platforms: [.macOS(.v15), .iOS(.v18)],
    products: [
        .library(name: "TangentKit", targets: ["TangentKit"]),
    ],
    targets: [
        .target(name: "TangentKit", linkerSettings: [.linkedLibrary("sqlite3")]),
        .testTarget(name: "TangentKitTests", dependencies: ["TangentKit"]),
    ]
)
