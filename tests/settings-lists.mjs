// What the application lists of a settings page answered, for the log of a failed test. A page without an application's
// button looks the same after a failed call, a refusal and a check that was too slow. The log is public, so a report
// names only the level, the status and the application IDs.
export function settingsLists(page, wait = 5000) {
  const lists = []
  const level = request => /\/api\/v1\/admin\/application-settings\/(server|organization)$/.exec(new URL(request.url()).pathname)?.[1]
  page.on('response', response => {
    if (level(response)) lists.push([level(response) + ' ' + response.status(), response.json().then(({applications, unavailable}) =>
      `applications: ${applications.map(app => app.id).join(', ') || 'none'}; incomplete: ${unavailable}`).catch(() => 'no list')])
  })
  page.on('requestfailed', request => {
    if (level(request)) lists.push([level(request) + ' failed', request.failure()?.errorText ?? 'no reason'])
  })
  // An answer can stop after its headers. Its body must not keep the test from ending with its own error.
  return async () => {
    let timer
    const late = new Promise(resolve => { timer = setTimeout(resolve, wait, 'the body did not arrive') })
    const answers = await Promise.all(lists.map(async ([head, body]) => head + ' ' + await Promise.race([body, late])))
    clearTimeout(timer)
    return answers.join('\n') || 'none'
  }
}
