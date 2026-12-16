const listeners = new Set<(deviceID: string, sessionID: string) => void>()

export function onAnswerPurge(listener: (deviceID: string, sessionID: string) => void) {
  listeners.add(listener)
}

export function purgeAnswers(deviceID: string | undefined, sessionID: string) {
  if (deviceID === undefined) return
  for (const listener of listeners) listener(deviceID, sessionID)
}
