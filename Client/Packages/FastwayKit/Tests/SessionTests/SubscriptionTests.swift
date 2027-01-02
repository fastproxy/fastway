import Domain
import Fixtures
import Session
import Testing

struct SubscriptionTests {
    @Test func addingAndChangingPolicyKeepPinsAndRemovalRequiresClearingThem() async throws {
        let engine = FixtureEngine(.firstUse)
        let store = SessionStore(engine: engine)
        await store.start()
        let first = "https://one.example/feed"
        let second = "https://two.example/feed"
        let create = try #require(store.changeSubscription(.add(address: first, minutes: 15)))
        #expect(!store.canAddSubscription)
        #expect(await create.value == nil)
        #expect(store.onlySubscription?.addGroup == "AUTO")
        try await engine.remember(node: "Local", in: "AUTO", enabled: true)
        let reopened = SessionStore(engine: engine)
        await reopened.start()
        let add = try #require(reopened.changeSubscription(.add(address: second, minutes: 30)))
        #expect(await add.value == nil)
        #expect(reopened.subscriptions.map(\.address) == [first, second])
        let policy = try #require(reopened.changeSubscription(.policy(.adaptive)))
        #expect(await policy.value == nil)
        #expect(reopened.operationNotice == .subscriptionPolicySaved)
        #expect(reopened.subscriptions.map(\.autoPolicy) == [.adaptive, .adaptive])
        #expect(reopened.subscriptions.map(\.refreshMinutes) == [15, 30])
        #expect(reopened.hasRememberedSelections)
        let added = try #require(reopened.subscriptions.last)
        #expect(reopened.changeSubscription(.remove(added)) == nil)
        reopened.clearRememberedSelections()
        let remove = try #require(reopened.changeSubscription(.remove(added)))
        #expect(await remove.value == nil)
        #expect(reopened.operationNotice == .subscriptionRemoved)
        let retained = try #require(reopened.onlySubscription)
        #expect(retained.address == first)
        #expect(reopened.changeSubscription(.remove(retained)) == nil)
    }

    @Test func intervalEditKeepsPinsWhileChangingAddressRequiresConfirmation() async throws {
        let engine = FixtureEngine()
        try await engine.remember(node: "Local", in: "AUTO", enabled: true)
        let store = SessionStore(engine: engine)
        await store.start()
        let source = try #require(store.onlySubscription)
        let edit = try #require(store.changeSubscription(.update(source, address: source.address, minutes: 12)))
        #expect(await edit.value == nil)
        #expect(store.hasRememberedSelections)
        let saved = try #require(store.onlySubscription)
        #expect(saved.address == source.address && saved.refreshMinutes == 12)
        let next = "https://new.example/feed"
        #expect(store.changeSubscription(.update(source, address: nil, minutes: 40)) == nil)
        let change = SubscriptionChange.update(saved, address: next, minutes: 15)
        #expect(store.changeSubscription(change) == nil)
        #expect(store.onlySubscription == saved)
        let confirmed = try #require(store.changeSubscription(change, confirmingPinReset: true))
        #expect(await confirmed.value == nil)
        #expect(store.onlySubscription?.address == next)
        #expect(!store.hasRememberedSelections)
    }

    @Test func duplicatesAndRejectedChangesLeaveExistingProvidersUsable() async throws {
        let engine = FixtureEngine()
        engine.savedProviders = ["first", "second"]
        let store = SessionStore(engine: engine)
        await store.start()
        let original = store.subscriptions
        let source = try #require(original.first)
        let other = try #require(original.last)
        let duplicate = try #require(store.changeSubscription(.add(address: source.address, minutes: 22)))
        #expect(await duplicate.value == .subscriptionExists)
        let edit = try #require(store.changeSubscription(.update(other, address: source.address, minutes: 22)))
        #expect(await edit.value == .subscriptionExists)
        engine.subscriptionFailure = .anotherInstanceRunning
        let policy = try #require(store.changeSubscription(.policy(.adaptive)))
        #expect(await policy.value == .anotherInstanceRunning)
        #expect(store.subscriptions == original)
        #expect(store.canRefresh(provider: other.name))
    }

    @Test func activeConnectionAndPendingRefreshBlockProfileChanges() async throws {
        let store = SessionStore(engine: FixtureEngine())
        await store.start()
        let source = try #require(store.onlySubscription)
        let command = SubscriptionChange.update(source, address: nil, minutes: 25)
        let refresh = try #require(store.refresh(provider: source.name))
        #expect(store.changeSubscription(command) == nil)
        #expect(await refresh.value == nil)
        let connection = try #require(store.connect())
        #expect(store.changeSubscription(command) == nil)
        #expect(await connection.value == nil)
        #expect(!store.canAddSubscription)
        #expect(store.changeSubscription(command) == nil)
        #expect(store.changeSubscription(.policy(.adaptive)) == nil)
        let stop = try #require(store.disconnect())
        #expect(await stop.value == nil)
        #expect(store.onlySubscription == source)
        #expect(store.canAddSubscription)
    }

    @Test func customGroupsAndStandbyDoNotOfferStructuralChanges() async throws {
        let engine = FixtureEngine()
        engine.subscriptionGroup = nil
        let custom = SessionStore(engine: engine)
        await custom.start()
        #expect(!custom.canAddSubscription)
        #expect(custom.changeSubscription(.policy(.adaptive)) == nil)
        #expect(custom.changeSubscription(.add(address: "https://new.example", minutes: 2)) == nil)
        let source = try #require(custom.onlySubscription)
        let edit = try #require(custom.changeSubscription(.update(source, address: nil, minutes: 2)))
        #expect(await edit.value == nil)
        #expect(custom.onlySubscription?.refreshMinutes == 2)
        let standby = SessionStore(engine: FixtureEngine(.standby))
        await standby.start()
        #expect(!standby.canAddSubscription)
        #expect(standby.changeSubscription(.policy(.urlTest)) == nil)
        #expect(standby.refresh(provider: "example") == nil)
    }
}
