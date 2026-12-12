/** Asks the OS for an unused loopback port, so concurrent checkouts never share one fixture server. */
export async function freePort(): Promise<number> {
  const probe = Bun.serve({ hostname: "127.0.0.1", port: 0, fetch: () => new Response("") })
  const chosen = probe.port
  await probe.stop(true)
  if (chosen === undefined) throw new Error("No free port was assigned for the fixture server")
  return chosen
}
