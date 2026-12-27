import type { Costs } from './generated'

export function micros(usd: string) {
  if (!/^\d{1,13}(\.\d{1,6})?$/.test(usd)) return null
  const [whole, fraction = ''] = usd.split('.')
  const result = BigInt(whole + fraction.padEnd(6, '0'))
  return result > 9223372036854775807n ? null : result.toString()
}
export function money(value: string | bigint, short = false) {
  const amount = BigInt(value)
  if (short && amount > 0n && amount < 10000n) return '<$0.01'
  const micro = (amount % 1000000n).toString().padStart(6, '0')
  return '$' + amount / 1000000n + '.' + (short ? micro.slice(0, 2) : micro)
}
export function balance(costs: Costs) {
  const left = BigInt(costs.budget_micro_usd) - BigInt(costs.spent_micro_usd) - BigInt(costs.held_micro_usd)
  return { available: left < 0n ? 0n : left, overrun: left < 0n ? -left : 0n }
}
export function latency(start: string | null, end: string | null) {
  if (start === null || end === null || BigInt(end) < BigInt(start)) return null
  return Number((BigInt(end) - BigInt(start)) / 1000000n)
}
