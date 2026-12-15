import { validAddress } from "./controller.js"

export const nativeHost = "com.ycoding.extension"
export const method = "service.address"

async function request(api, operation) {
  let response
  try {
    response = await api.runtime.sendNativeMessage(nativeHost, { method: operation })
  } catch (error) {
    return { error: error?.message === "Specified native messaging host not found." ? "hostMissing" : "hostError" }
  }
  if (response?.error === "unavailable") return { error: "unavailable" }
  if (response?.error !== undefined || !validAddress(response?.address)) return { error: "hostError" }
  const service = { address: response.address, serviceChannel: response.channel }
  if (operation === method) return service
  if (typeof response.profileID !== "string" || !/^[A-Za-z0-9_-]{43}$/.test(response.profileID)) return { error: "hostError" }
  return { ...service, profileID: response.profileID }
}

export function pair(api) {
  return request(api, "profile.connect")
}

export function createDiscovery(api) {
  let pending
  return function discover() {
    pending ??= request(api, method).finally(() => { pending = undefined })
    return pending
  }
}
