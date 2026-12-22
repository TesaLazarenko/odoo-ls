try:
    env['test_new_api.message'].search([('attributes', '=', '"Test"')])
    print('RESULT no error')
except Exception as e:
    print('RESULT', type(e).__name__, str(e)[:160])
