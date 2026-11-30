cls = type(env['ir.http'])
print('RESULT', env['ir.http']._get_translation_frontend_modules_name())
print('RESULT MRO', [c.__module__ for c in cls.__mro__ if '_get_translation_frontend_modules_name' in c.__dict__])
