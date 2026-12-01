{
    'name': 'W08 LSP',
    'version': '1.0',
    'depends': ['base', 'web'],
    'data': [
        'security/ir.model.access.csv',
        'views/thing_views.xml',
        'data/thing_data.xml',
        'report/thing_report.xml',
    ],
    'assets': {
        'web.assets_backend': [
            'w08_lsp/static/src/thing.js',
            'w08_lsp/static/src/thing.scss',
            'w08_lsp/static/src/thing.xml',
        ],
    },
}
