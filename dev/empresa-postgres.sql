-- A made-up company to try tblr on PostgreSQL: 6 schemas, ~30 tables, views, a materialized view, every common
-- type (jsonb, arrays, enums, uuid, inet, ranges, bytea), NULLs and empty texts, odd names, a table without a
-- primary key, a big table (600k rows, shown as an estimate) and a read-only user.
--   docker exec -i tblr-pg psql -U postgres -c 'drop database if exists empresa' -c 'create database empresa'
--   docker exec -i tblr-pg psql -U postgres -d empresa -q < dev/empresa-postgres.sql

create schema ventas;
create schema inventario;
create schema rrhh;
create schema soporte;
create schema auditoria;

-- ---- public: customers and places ----
create table paises (codigo char(2) primary key, nombre text not null unique);
insert into paises values ('CL','Chile'),('PE','Perú'),('AR','Argentina'),('MX','México'),('CO','Colombia'),('ES','España');

create table ciudades (id serial primary key, pais char(2) not null references paises(codigo), nombre text not null, poblacion int);
insert into ciudades (pais, nombre, poblacion) values
 ('CL','Santiago',6500000),('CL','Valparaíso',300000),('CL','Concepción',220000),('CL','Temuco',280000),
 ('PE','Lima',9700000),('PE','Arequipa',1000000),('PE','Cusco',430000),('AR','Buenos Aires',3000000),('AR','Córdoba',1400000),
 ('MX','Ciudad de México',9200000),('MX','Monterrey',1100000),('CO','Bogotá',7400000),('CO','Medellín',2500000),('ES','Madrid',3300000),('ES','Ñuñoa de Prueba',null);

create table clientes (
  id bigserial primary key,
  rut text unique,
  nombre text not null,
  email text,
  telefono text,
  ciudad_id int references ciudades(id),
  segmento text not null default 'normal' check (segmento in ('normal','pyme','corporativo')),
  activo boolean not null default true,
  creado timestamptz not null default now(),
  preferencias jsonb,
  notas text
);
comment on table clientes is 'Clientes de la empresa';
comment on column clientes.rut is 'Identificador tributario, puede faltar';
insert into clientes (rut, nombre, email, telefono, ciudad_id, segmento, activo, creado, preferencias, notas)
select
  case when i % 23 = 0 then null else (10000000 + i * 37)::text || '-' || (i % 10) end,
  (array['Ana','Beto','Carolina','Diego','Elena','Felipe','Gabriela','Héctor','Isidora','Joaquín','Karen','Luis','María José','Nicolás','Olivia','Pablo','Renata','Sebastián','Trinidad','Valentina'])[1 + i % 20]
   || ' ' || (array['Rojas','Muñoz','González','Pérez','Soto','Contreras','Silva','Martínez','Sepúlveda','Morales','Fuentes','Araya','Quispe','Huamán'])[1 + (i * 7) % 14],
  case when i % 17 = 0 then null when i % 31 = 0 then '' else 'cliente' || i || '@example.com' end,
  case when i % 5 = 0 then null else '+56 9 ' || lpad((i * 7919 % 100000000)::text, 8, '0') end,
  case when i % 41 = 0 then null else 1 + i % 15 end,
  (array['normal','normal','normal','pyme','corporativo'])[1 + i % 5],
  i % 13 <> 0,
  now() - (i % 900) * interval '1 day' - (i % 1440) * interval '1 minute',
  case when i % 3 = 0 then jsonb_build_object('boletin', i % 2 = 0, 'idioma', (array['es','en','pt'])[1 + i % 3], 'canales', jsonb_build_array('email','sms')) end,
  case when i % 50 = 0 then 'Prefiere que lo llamen en la tarde.' || chr(10) || 'Despacho a otra dirección.' when i % 77 = 0 then repeat('Texto largo de prueba para ver cómo se corta una celda muy ancha. ', 8) end
from generate_series(1, 5000) i;

create table direcciones (id serial primary key, cliente_id bigint not null references clientes(id) on delete cascade, calle text not null, numero text, comuna text, principal boolean default false);
insert into direcciones (cliente_id, calle, numero, comuna, principal)
select 1 + (i % 5000), 'Calle ' || (array['Los Aromos','Providencia','Grecia','Larraín','Irarrázaval','Matta'])[1 + i % 6], (i % 3000)::text, case when i % 9 = 0 then null else 'Comuna ' || (i % 40) end, i % 2 = 0
from generate_series(1, 7000) i;

create table etiquetas (id smallserial primary key, nombre text not null unique, color text);
insert into etiquetas (nombre, color) values ('vip','#e5c890'),('moroso','#e78284'),('nuevo','#a6d189'),('mayorista','#8caaee'),('sin contacto',null);

create table clientes_etiquetas (cliente_id bigint references clientes(id) on delete cascade, etiqueta_id smallint references etiquetas(id), desde date not null default current_date, primary key (cliente_id, etiqueta_id));
insert into clientes_etiquetas (cliente_id, etiqueta_id, desde) select 1 + i % 5000, 1 + i % 5, current_date - (i % 400) from generate_series(1, 3000) i on conflict do nothing;

-- odd names: spaces, capitals, reserved words
create table "Clientes VIP" ("Cliente" bigint primary key references clientes(id), "user" text, "order" int, "fecha de alta" date);
insert into "Clientes VIP" select id, 'usuario' || id, id % 10, current_date - (id % 100)::int from clientes where segmento = 'corporativo' limit 40;

-- ---- inventario ----
create type inventario.unidad as enum ('unidad','caja','kilo','litro');
create table inventario.categorias (id serial primary key, nombre text not null, padre_id int references inventario.categorias(id));
insert into inventario.categorias (nombre, padre_id) values ('Oficina',null),('Tecnología',null),('Hogar',null),('Papelería',1),('Escritorio',1),('Audio',2),('Computación',2),('Cocina',3),('Iluminación',3);

create table inventario.productos (
  id serial primary key,
  sku text not null unique,
  nombre text not null,
  categoria_id int references inventario.categorias(id),
  precio numeric(12,2) not null check (precio >= 0),
  costo numeric(12,2),
  unidad inventario.unidad not null default 'unidad',
  etiquetas text[],
  atributos jsonb,
  peso_kg real,
  descontinuado boolean default false,
  foto bytea
);
insert into inventario.productos (sku, nombre, categoria_id, precio, costo, unidad, etiquetas, atributos, peso_kg, descontinuado, foto)
select 'SKU-' || lpad(i::text, 5, '0'),
  (array['Cuaderno','Lápiz','Mochila','Audífonos','Silla','Monitor','Teclado','Lámpara','Tetera','Parlante'])[1 + i % 10] || ' modelo ' || i,
  1 + i % 9, round((random() * 200000)::numeric, 2), case when i % 7 = 0 then null else round((random() * 100000)::numeric, 2) end,
  (array['unidad','caja','kilo','litro'])[1 + i % 4]::inventario.unidad,
  case when i % 4 = 0 then null else (array['oferta','nuevo','importado'])[1:1 + i % 3] end,
  jsonb_build_object('color', (array['negro','blanco','azul','rojo'])[1 + i % 4], 'garantia_meses', 6 + i % 30, 'dimensiones', jsonb_build_object('alto', i % 50, 'ancho', i % 80)),
  (i % 300) / 10.0, i % 19 = 0, case when i % 25 = 0 then decode(md5(i::text), 'hex') end
from generate_series(1, 800) i;

create table inventario.bodegas (id serial primary key, nombre text not null, ciudad_id int references ciudades(id), capacidad int);
insert into inventario.bodegas (nombre, ciudad_id, capacidad) values ('Central',1,100000),('Norte',4,20000),('Lima Sur',5,50000),('Bodega Ñ',null,null);

create table inventario.stock (producto_id int references inventario.productos(id), bodega_id int references inventario.bodegas(id), cantidad int not null default 0, actualizado timestamptz default now(), primary key (producto_id, bodega_id));
insert into inventario.stock select p, b, (p * b * 13) % 500, now() - (p % 30) * interval '1 day' from generate_series(1, 800) p, generate_series(1, 4) b;

create table inventario.movimientos (id bigserial primary key, producto_id int not null references inventario.productos(id), bodega_id int not null references inventario.bodegas(id), cantidad int not null, motivo text, momento timestamptz not null);
insert into inventario.movimientos (producto_id, bodega_id, cantidad, motivo, momento)
select 1 + i % 800, 1 + i % 4, (i % 41) - 20, (array['venta','compra','ajuste','devolución'])[1 + i % 4], now() - (i % 100000) * interval '5 minutes'
from generate_series(1, 150000) i;
create index on inventario.movimientos (producto_id, momento desc);

create materialized view inventario.stock_bajo as
  select p.sku, p.nombre, sum(s.cantidad) as total from inventario.productos p join inventario.stock s on s.producto_id = p.id group by p.sku, p.nombre having sum(s.cantidad) < 200;

-- ---- ventas ----
create type ventas.estado_pedido as enum ('pendiente','pagado','enviado','entregado','cancelado');
create table ventas.cupones (codigo text primary key, descuento_pct int check (descuento_pct between 1 and 90), vence date, usos int default 0);
insert into ventas.cupones values ('BIENVENIDA',10,current_date + 30,120),('CYBER',25,current_date - 5,900),('VIP50',50,null,3);

create table ventas.pedidos (
  id bigserial primary key,
  cliente_id bigint not null references clientes(id),
  estado ventas.estado_pedido not null default 'pendiente',
  cupon text references ventas.cupones(codigo),
  creado timestamptz not null,
  enviado timestamptz,
  total numeric(14,2) not null default 0,
  observacion text
);
insert into ventas.pedidos (cliente_id, estado, cupon, creado, enviado, total, observacion)
select 1 + (i * 13) % 5000, (array['pendiente','pagado','enviado','entregado','cancelado'])[1 + i % 5]::ventas.estado_pedido,
  case when i % 11 = 0 then 'BIENVENIDA' when i % 29 = 0 then 'CYBER' end,
  now() - (i % 700) * interval '1 day' - (i % 600) * interval '1 minute',
  case when i % 5 in (2,3) then now() - (i % 700) * interval '1 day' + interval '2 days' end,
  round((random() * 500000)::numeric, 2), case when i % 97 = 0 then 'Entregar en conserjería' end
from generate_series(1, 60000) i;
create index on ventas.pedidos (cliente_id);
create index on ventas.pedidos (estado, creado);

create table ventas.pedido_items (pedido_id bigint references ventas.pedidos(id) on delete cascade, linea smallint, producto_id int not null references inventario.productos(id), cantidad int not null check (cantidad > 0), precio_unitario numeric(12,2) not null, primary key (pedido_id, linea));
insert into ventas.pedido_items select 1 + i / 3, (i % 3) + 1, 1 + (i * 7) % 800, 1 + i % 5, round((random() * 100000)::numeric, 2) from generate_series(0, 179999) i;

create table ventas.pagos (id uuid primary key default gen_random_uuid(), pedido_id bigint not null references ventas.pedidos(id), metodo text not null, monto numeric(14,2) not null, pagado timestamptz, respuesta jsonb);
insert into ventas.pagos (pedido_id, metodo, monto, pagado, respuesta)
select i, (array['tarjeta','transferencia','efectivo','webpay'])[1 + i % 4], round((random() * 500000)::numeric, 2), case when i % 6 = 0 then null else now() - (i % 700) * interval '1 day' end,
  jsonb_build_object('codigo', i % 3 = 0, 'autorizacion', md5(i::text))
from generate_series(1, 40000) i;

create table ventas.facturas (numero int primary key, pedido_id bigint unique references ventas.pedidos(id), emitida date not null, neto numeric(14,2), iva numeric(14,2) generated always as (round(neto * 0.19, 2)) stored);
insert into ventas.facturas (numero, pedido_id, emitida, neto) select 100000 + i, i * 2, current_date - (i % 600), round((random() * 400000)::numeric, 2) from generate_series(1, 20000) i;

create view ventas.resumen_mensual as
  select date_trunc('month', creado)::date as mes, estado, count(*) as pedidos, sum(total) as total from ventas.pedidos group by 1, 2;

-- ---- rrhh ----
create table rrhh.departamentos (id serial primary key, nombre text not null unique, presupuesto numeric(14,0));
insert into rrhh.departamentos (nombre, presupuesto) values ('Ventas',90000000),('Tecnología',150000000),('Bodega',40000000),('Finanzas',60000000),('Soporte',35000000);
create table rrhh.empleados (id serial primary key, nombre text not null, departamento_id int references rrhh.departamentos(id), jefe_id int references rrhh.empleados(id), cargo text, ingreso date not null, sueldo numeric(12,0), correo text unique);
insert into rrhh.empleados (nombre, departamento_id, jefe_id, cargo, ingreso, sueldo, correo)
select 'Empleado ' || i, 1 + i % 5, case when i > 5 then 1 + i % 5 end, (array['Analista','Ejecutivo','Jefe','Técnico','Asistente'])[1 + i % 5], current_date - (i * 17 % 4000), 600000 + (i * 7919 % 3000000), 'empleado' || i || '@empresa.cl'
from generate_series(1, 300) i;
create table rrhh.vacaciones (id serial primary key, empleado_id int not null references rrhh.empleados(id), periodo daterange not null, aprobada boolean);
insert into rrhh.vacaciones (empleado_id, periodo, aprobada) select 1 + i % 300, daterange(current_date + (i % 200), current_date + (i % 200) + 1 + i % 14), case when i % 4 = 0 then null else i % 3 <> 0 end from generate_series(1, 500) i;

-- ---- soporte ----
create type soporte.prioridad as enum ('baja','media','alta','urgente');
create table soporte.tickets (id serial primary key, cliente_id bigint references clientes(id), asunto text not null, detalle text, prioridad soporte.prioridad not null default 'media', abierto timestamptz not null, cerrado timestamptz, asignado_a int references rrhh.empleados(id));
insert into soporte.tickets (cliente_id, asunto, detalle, prioridad, abierto, cerrado, asignado_a)
select 1 + (i * 3) % 5000, (array['No llegó mi pedido','Factura con error','Cambio de dirección','Producto dañado','Consulta de stock'])[1 + i % 5],
  case when i % 4 = 0 then 'Detalle:' || chr(10) || '- paso uno' || chr(10) || '- paso dos' || chr(10) || '{"pedido": ' || i || '}' end,
  (array['baja','media','alta','urgente'])[1 + i % 4]::soporte.prioridad, now() - (i % 300) * interval '1 day', case when i % 3 = 0 then now() - (i % 300) * interval '1 day' + interval '3 hours' end, case when i % 6 = 0 then null else 1 + i % 300 end
from generate_series(1, 4000) i;
create table soporte.comentarios (id bigserial primary key, ticket_id int not null references soporte.tickets(id) on delete cascade, autor text, texto text not null, creado timestamptz default now());
insert into soporte.comentarios (ticket_id, autor, texto) select 1 + i % 4000, case when i % 2 = 0 then 'cliente' else 'soporte' end, 'Comentario número ' || i from generate_series(1, 12000) i;

-- ---- auditoria: big, and one table without a primary key ----
create table auditoria.eventos (id bigserial primary key, momento timestamptz not null, usuario text, accion text not null, tabla text, ip inet, datos jsonb);
insert into auditoria.eventos (momento, usuario, accion, tabla, ip, datos)
select now() - i * interval '7 seconds', 'usuario' || (i % 50), (array['insert','update','delete','login','logout'])[1 + i % 5], (array['clientes','ventas.pedidos','inventario.stock',null])[1 + i % 4],
  ('10.0.' || (i % 256) || '.' || (i * 7 % 256))::inet, case when i % 10 = 0 then jsonb_build_object('antes', i, 'despues', i + 1) end
from generate_series(1, 600000) i;
create table auditoria.registro_sin_llave (momento timestamptz, nivel text, mensaje text);
insert into auditoria.registro_sin_llave select now() - i * interval '1 minute', (array['info','aviso','error'])[1 + i % 3], 'tarea ' || i || ' terminada' from generate_series(1, 2000) i;
create table auditoria.sesiones (token uuid primary key default gen_random_uuid(), usuario text not null, desde inet, inicio timestamptz not null, fin timestamptz);
insert into auditoria.sesiones (usuario, desde, inicio, fin) select 'usuario' || (i % 50), ('192.168.1.' || (i % 255))::inet, now() - i * interval '1 hour', case when i % 4 = 0 then null else now() - i * interval '1 hour' + interval '30 minutes' end from generate_series(1, 5000) i;

-- an empty table, for the empty state
create table soporte.encuestas (id serial primary key, ticket_id int references soporte.tickets(id), nota smallint check (nota between 1 and 7), comentario text);

analyze;

-- a user that only reads ventas and public (and can't see rrhh at all)
do $$ begin if not exists (select from pg_roles where rolname = 'lector_empresa') then create role lector_empresa login password 'lector'; end if; end $$;
grant connect on database empresa to lector_empresa;
grant usage on schema public, ventas, inventario to lector_empresa;
grant select on all tables in schema public, ventas, inventario to lector_empresa;
-- and may change only the tickets
grant usage on schema soporte to lector_empresa;
grant select, insert, update on soporte.tickets to lector_empresa;
