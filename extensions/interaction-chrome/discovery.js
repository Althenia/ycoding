import { validAddress } from "./controller.js"

export const nativeHost = "com.ycoding.extension"
export const method = "service.address"

async function request(api, operation) {
  const response = await api.runtime.sendNativeMessage(nativeHost, { method: operation }).catch(() => undefined)
  if (!validAddress(response?.address)) return undefined
  const service = { address: response.address, serviceChannel: response.channel }
  if (operation === method) return service
  if (typeof response.profileID !== "string" || !/^[A-Za-z0-9_-]{43}$/.test(response.profileID)) return undefined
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
