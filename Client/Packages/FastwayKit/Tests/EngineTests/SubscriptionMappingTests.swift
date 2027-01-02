import Domain
@testable import Engine
import FastwayCore
import Foundation
import Testing

struct SubscriptionMappingTests {
    @Test func savedProvidersKeepTheirOwnEditingPermissions() throws {
        let json = """
        [
          {"name":"first","address":"https://one.example","refreshMinutes":30,
           "addGroup":"AUTO","autoPolicy":"url-test","canRemove":false},
          {"name":"second","address":"https://two.example","refreshMinutes":12,
           "addGroup":"Work","autoPolicy":"adaptive","canRemove":true},
          {"name":"custom","address":"https://three.example","refreshMinutes":55}
        ]
        """
        let subscriptions = try JSONDecoder().decode([SubscriptionSetting].self, from: Data(json.utf8)).map(Subscription.init)
        #expect(subscriptions.map(\.name) == ["first", "second", "custom"])
        #expect(subscriptions.map(\.refreshMinutes) == [30, 12, 55])
        #expect(subscriptions.map(\.addGroup) == ["AUTO", "Work", nil])
        #expect(subscriptions.map(\.canRemove) == [false, true, false])
        #expect(subscriptions.map(\.autoPolicy) == [.urlTest, .adaptive, nil])
    }
}
