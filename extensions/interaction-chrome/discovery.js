import { validAddress } from "./controller.js"

export const nativeHost = "com.ycoding.extension"
export const method = "service.address"

export function createDiscovery(api) {
  let pending
  return function discover() {
    pending ??= api.runtime
      .sendNativeMessage(nativeHost, { method })
      .then((response) => validAddress(response?.address) ? response.address : undefined)
      .catch(() => undefined)
    return pending
  }
}