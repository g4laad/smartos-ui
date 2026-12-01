const isObject = value => value !== null && typeof value === 'object' && !Array.isArray(value)

export function mergeProperties (guided, additional, strategy) {
  if (!isObject(additional)) {
    throw new TypeError('Additional Properties must be a JSON object')
  }
  if (strategy === 'ignore') return additional
  if (strategy !== 'extend' && strategy !== 'replace') {
    throw new TypeError('Unknown merge strategy')
  }
  const winner = strategy === 'extend' ? guided : additional
  const other = strategy === 'extend' ? additional : guided
  const result = { ...other, ...winner }
  for (const key of ['customer_metadata', 'internal_metadata']) {
    if (Object.hasOwn(guided, key) && Object.hasOwn(additional, key)) {
      if (!isObject(guided[key]) || !isObject(additional[key])) {
        throw new TypeError(`${key} must be a JSON object when merging metadata`)
      }
      result[key] = { ...other[key], ...winner[key] }
    }
  }
  return result
}
