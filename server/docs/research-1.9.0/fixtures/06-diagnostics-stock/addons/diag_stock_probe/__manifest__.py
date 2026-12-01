{
    'name': 'diag_stock_probe',
    'depends': ['base'],
    'data': ['data/res.partner.category.csv'],
    'assets': {
        'web.assets_backend': [
            'diag_stock_probe/static/src/*.xml',
        ],
    },
}
