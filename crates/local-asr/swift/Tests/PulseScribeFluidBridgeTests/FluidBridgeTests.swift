import Foundation
import XCTest

@testable import PulseScribeFluidBridge

private final class AtomicFlag: @unchecked Sendable {
    private let lock = NSLock()
    private var value = false

    func set() {
        lock.lock()
        value = true
        lock.unlock()
    }

    func get() -> Bool {
        lock.lock()
        defer { lock.unlock() }
        return value
    }
}

final class FluidBridgeTests: XCTestCase {
    func testRunBlockingReturnsValueWithoutCancellation() throws {
        let value = try runBlocking(isCancelled: { false }) {
            return 42
        }
        XCTAssertEqual(value, 42)
    }

    func testRunBlockingSkipsOperationWhenPreCancelled() {
        let started = AtomicFlag()
        XCTAssertThrowsError(
            try runBlocking(isCancelled: { true }) {
                started.set()
                return 1
            }
        ) { error in
            XCTAssertTrue(error is CancellationError, "expected CancellationError, got \(error)")
        }
        XCTAssertFalse(started.get(), "pre-cancelled runBlocking must not launch operation")
    }

    func testRunBlockingCancelsInFlightTaskAndWaitsForTeardown() {
        let cancelFlag = AtomicFlag()
        let taskObservedCancel = AtomicFlag()
        let teardownFinished = AtomicFlag()

        DispatchQueue.global().asyncAfter(deadline: .now() + .milliseconds(30)) {
            cancelFlag.set()
        }

        let start = Date()
        XCTAssertThrowsError(
            try runBlocking(isCancelled: { cancelFlag.get() }) {
                defer {
                    if Task.isCancelled {
                        taskObservedCancel.set()
                        // Simulate brief cleanup work before exiting; runBlocking must wait.
                        usleep(20_000)
                    }
                    teardownFinished.set()
                }
                for _ in 0..<200 {
                    try Task.checkCancellation()
                    try await Task.sleep(nanoseconds: 5_000_000)
                }
                return "finished"
            }
        ) { error in
            XCTAssertTrue(error is CancellationError, "expected CancellationError, got \(error)")
        }
        let elapsedMs = Date().timeIntervalSince(start) * 1000.0

        XCTAssertTrue(taskObservedCancel.get(), "in-flight Swift task must observe cancellation")
        XCTAssertTrue(
            teardownFinished.get(),
            "runBlocking must wait for task teardown before returning"
        )
        XCTAssertLessThan(
            elapsedMs,
            500.0,
            "mid-flight cancellation should abort promptly instead of running to completion"
        )
    }
}
