import FastwayCore
import Foundation

do {
    try ProxyRecovery.run(arguments: Array(CommandLine.arguments.dropFirst()))
} catch {
    exit(EXIT_FAILURE)
}
