// swift-tools-version: 5.10
import PackageDescription

let package = Package(
    name: "MP3Encoder",
    platforms: [.macOS(.v13)],
    products: [
        .library(name: "MP3Core", targets: ["MP3Core"]),
        .executable(name: "mp3enc-swift", targets: ["mp3enc-swift"]),
    ],
    targets: [
        .target(
            name: "MP3Core",
            swiftSettings: [.unsafeFlags(["-Ounchecked", "-wmo"], .when(configuration: .release))]
        ),
        .executableTarget(name: "mp3enc-swift", dependencies: ["MP3Core"]),
        .testTarget(name: "MP3CoreTests", dependencies: ["MP3Core"]),
    ]
)
