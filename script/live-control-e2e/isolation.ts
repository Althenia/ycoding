export function requireIsolatedMac() {
  if (process.env.YCODING_TEST_ISOLATED_MACOS !== "1") throw new Error("Native control requires an isolated Mac test session")
}
