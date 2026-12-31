import DesignSystem
import Testing

struct SteadyRateTests {
    @Test(arguments: [0, 1, 999, 9_994, 9_996, 99_940, 99_960, 999_400, 999_600, 9_996_000, 99_960_000, 1_110_000_000])
    func alwaysShowsThreeDigits(bytesPerSecond: Double) {
        let rate = ScaledQuantity.steadyRate(bytesPerSecond)
        #expect(rate.value.filter(\.isNumber).count == 3)
        #expect(ScaledQuantity.rateUnits.contains(rate.unit))
        #expect(ScaledQuantity.rate(bytesPerSecond).value.count <= ScaledQuantity.widestValue.count)
    }
}
