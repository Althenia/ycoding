import { validAddress } from "./controller.js"

export const nativeHost = "com.ycoding.extension"
export const method = "service.address"

export function createDiscovery(api) {
  let pending
  let cached
  let expires = 0
  return function discover(refresh = false) {
    if (!refresh && Date.now() < expires) return Promise.resolve(cached)
    pending ??= api.runtime
      .sendNativeMessage(nativeHost, { method })
      .then((response) => validAddress(response?.address) ? { address: response.address, serviceChannel: response.channel } : undefined)
      .catch(() => undefined)
      .then((service) => {
        pending = undefined
        cached = service
        expires = Date.now() + 5000
        return service
      })
    return pending
  }
}
