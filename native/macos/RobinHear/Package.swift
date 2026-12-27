// swift-tools-version: 6.2
import PackageDescription

let package = Package(
    name: "RobinHear",
    platforms: [.macOS(.v14)],
    products: [.executable(name: "RobinHear", targets: ["RobinHear"])],
    dependencies: [
        .package(
            url: "https://github.com/FluidInference/FluidAudio.git",
            revision: "e2097ea7cca9e1457c927d16e3aea97053f0e3b0",
            traits: []
        ),
    ],
    targets: [
        .executableTarget(
            name: "RobinHear",
            dependencies: [.product(name: "FluidAudio", package: "FluidAudio")],
            swiftSettings: [.enableUpcomingFeature("NonisolatedNonsendingByDefault")]
        ),
    ]
)
