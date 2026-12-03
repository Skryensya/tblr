-- The same made-up company on MySQL, smaller: 3 databases (empresa, empresa_logs, archivo), ~16 tables, a view,
-- JSON, ENUM, SET, BLOB, a table without a primary key and a read-only user.
--   docker exec -i tblr-my mysql -uroot -psecreto < dev/empresa-mysql.sql

DROP DATABASE IF EXISTS empresa; DROP DATABASE IF EXISTS empresa_logs; DROP DATABASE IF EXISTS archivo;
CREATE DATABASE empresa CHARACTER SET utf8mb4; CREATE DATABASE empresa_logs CHARACTER SET utf8mb4; CREATE DATABASE archivo CHARACTER SET utf8mb4;
USE empresa;
SET SESSION cte_max_recursion_depth = 1000000;

CREATE TABLE numeros (n INT PRIMARY KEY);
INSERT INTO numeros WITH RECURSIVE s(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM s WHERE n < 100000) SELECT n FROM s;

CREATE TABLE paises (codigo CHAR(2) PRIMARY KEY, nombre VARCHAR(80) NOT NULL UNIQUE);
INSERT INTO paises VALUES ('CL','Chile'),('PE','Perú'),('AR','Argentina'),('MX','México'),('CO','Colombia');

CREATE TABLE ciudades (id INT AUTO_INCREMENT PRIMARY KEY, pais CHAR(2) NOT NULL, nombre VARCHAR(80) NOT NULL, FOREIGN KEY (pais) REFERENCES paises(codigo));
INSERT INTO ciudades (pais, nombre) VALUES ('CL','Santiago'),('CL','Valparaíso'),('PE','Lima'),('PE','Arequipa'),('AR','Córdoba'),('MX','Monterrey'),('CO','Medellín');

CREATE TABLE clientes (
  id INT AUTO_INCREMENT PRIMARY KEY,
  nombre VARCHAR(120) NOT NULL,
  email VARCHAR(160) NULL,
  ciudad_id INT NULL,
  segmento ENUM('normal','pyme','corporativo') NOT NULL DEFAULT 'normal',
  canales SET('email','sms','whatsapp') NULL,
  activo TINYINT(1) NOT NULL DEFAULT 1,
  creado DATETIME NOT NULL,
  preferencias JSON NULL,
  notas TEXT NULL COMMENT 'Lo que dijo el cliente',
  FOREIGN KEY (ciudad_id) REFERENCES ciudades(id),
  INDEX (segmento, creado)
) COMMENT 'Clientes de la empresa';
INSERT INTO clientes (nombre, email, ciudad_id, segmento, canales, activo, creado, preferencias, notas)
SELECT CONCAT(ELT(1 + n % 10, 'Ana','Beto','Carolina','Diego','Elena','Felipe','Gabriela','Héctor','Isidora','Joaquín'), ' ', ELT(1 + (n * 7) % 8, 'Rojas','Muñoz','González','Pérez','Soto','Quispe','Silva','Araya')),
  CASE WHEN n % 17 = 0 THEN NULL WHEN n % 31 = 0 THEN '' ELSE CONCAT('cliente', n, '@example.com') END,
  CASE WHEN n % 41 = 0 THEN NULL ELSE 1 + n % 7 END,
  ELT(1 + n % 3, 'normal', 'pyme', 'corporativo'),
  CASE WHEN n % 4 = 0 THEN NULL ELSE ELT(1 + n % 3, 'email', 'email,sms', 'sms,whatsapp') END,
  n % 13 <> 0,
  NOW() - INTERVAL (n % 900) DAY,
  CASE WHEN n % 3 = 0 THEN JSON_OBJECT('boletin', n % 2 = 0, 'idioma', ELT(1 + n % 2, 'es', 'en')) END,
  CASE WHEN n % 50 = 0 THEN CONCAT('Llamar en la tarde.', CHAR(10), 'Despacho a otra dirección.') END
FROM numeros WHERE n <= 4000;

CREATE TABLE categorias (id INT AUTO_INCREMENT PRIMARY KEY, nombre VARCHAR(80) NOT NULL, padre_id INT NULL, FOREIGN KEY (padre_id) REFERENCES categorias(id));
INSERT INTO categorias (nombre, padre_id) VALUES ('Oficina',NULL),('Tecnología',NULL),('Papelería',1),('Audio',2);

CREATE TABLE productos (
  id INT AUTO_INCREMENT PRIMARY KEY,
  sku VARCHAR(20) NOT NULL UNIQUE,
  nombre VARCHAR(120) NOT NULL,
  categoria_id INT NULL,
  precio DECIMAL(12,2) NOT NULL,
  stock INT NOT NULL DEFAULT 0,
  atributos JSON NULL,
  foto BLOB NULL,
  FOREIGN KEY (categoria_id) REFERENCES categorias(id)
);
INSERT INTO productos (sku, nombre, categoria_id, precio, stock, atributos, foto)
SELECT CONCAT('SKU-', LPAD(n, 5, '0')), CONCAT(ELT(1 + n % 6, 'Cuaderno','Lápiz','Mochila','Audífonos','Monitor','Teclado'), ' modelo ', n), 1 + n % 4,
  ROUND(RAND(n) * 200000, 2), n * 7 % 300, JSON_OBJECT('color', ELT(1 + n % 3, 'negro','azul','rojo'), 'garantia', n % 24),
  CASE WHEN n % 20 = 0 THEN UNHEX(MD5(n)) END
FROM numeros WHERE n <= 500;

CREATE TABLE pedidos (
  id INT AUTO_INCREMENT PRIMARY KEY,
  cliente_id INT NOT NULL,
  estado ENUM('pendiente','pagado','enviado','entregado','cancelado') NOT NULL DEFAULT 'pendiente',
  creado DATETIME NOT NULL,
  total DECIMAL(14,2) NOT NULL,
  FOREIGN KEY (cliente_id) REFERENCES clientes(id) ON DELETE CASCADE,
  INDEX (estado, creado)
);
INSERT INTO pedidos (cliente_id, estado, creado, total)
SELECT 1 + (n * 13) % 4000, ELT(1 + n % 5, 'pendiente','pagado','enviado','entregado','cancelado'), NOW() - INTERVAL (n % 700) DAY, ROUND(RAND(n) * 500000, 2)
FROM numeros WHERE n <= 50000;

CREATE TABLE pedido_items (pedido_id INT NOT NULL, linea TINYINT NOT NULL, producto_id INT NOT NULL, cantidad INT NOT NULL, precio DECIMAL(12,2) NOT NULL,
  PRIMARY KEY (pedido_id, linea), FOREIGN KEY (pedido_id) REFERENCES pedidos(id) ON DELETE CASCADE, FOREIGN KEY (producto_id) REFERENCES productos(id));
INSERT INTO pedido_items SELECT 1 + (n - 1) DIV 2, 1 + (n - 1) % 2, 1 + (n * 7) % 500, 1 + n % 4, ROUND(RAND(n) * 100000, 2) FROM numeros WHERE n <= 100000;

CREATE TABLE `Ventas por Mes` (`mes` DATE PRIMARY KEY, `order` INT, `user` VARCHAR(40));
INSERT INTO `Ventas por Mes` SELECT DATE(NOW() - INTERVAL n MONTH) - INTERVAL (DAY(NOW()) - 1) DAY, n * 10, CONCAT('usuario', n) FROM numeros WHERE n <= 24;

CREATE VIEW resumen_estados AS SELECT estado, COUNT(*) AS pedidos, SUM(total) AS total FROM pedidos GROUP BY estado;

CREATE TABLE encuestas (id INT AUTO_INCREMENT PRIMARY KEY, nota TINYINT, comentario TEXT);

USE empresa_logs;
CREATE TABLE eventos (id BIGINT AUTO_INCREMENT PRIMARY KEY, momento DATETIME(3) NOT NULL, usuario VARCHAR(40), accion VARCHAR(20) NOT NULL, datos JSON NULL);
INSERT INTO eventos (momento, usuario, accion, datos)
SELECT NOW(3) - INTERVAL n SECOND, CONCAT('usuario', n % 30), ELT(1 + n % 4, 'insert','update','delete','login'), CASE WHEN n % 10 = 0 THEN JSON_OBJECT('id', n) END FROM empresa.numeros;
CREATE TABLE registro_sin_llave (momento DATETIME, nivel VARCHAR(10), mensaje VARCHAR(200));
INSERT INTO registro_sin_llave SELECT NOW() - INTERVAL n MINUTE, ELT(1 + n % 3, 'info','aviso','error'), CONCAT('tarea ', n, ' terminada') FROM empresa.numeros WHERE n <= 1500;

USE archivo;
CREATE TABLE pedidos_2023 LIKE empresa.pedidos;
CREATE TABLE notas (id INT AUTO_INCREMENT PRIMARY KEY, texto TEXT);
INSERT INTO notas (texto) VALUES ('archivo viejo'), (NULL), ('');

ANALYZE TABLE empresa.clientes, empresa.pedidos, empresa.pedido_items, empresa_logs.eventos;

-- a user that reads everything in empresa but changes only the surveys (encuestas)
DROP USER IF EXISTS 'lector_empresa'@'%';
CREATE USER 'lector_empresa'@'%' IDENTIFIED BY 'lector';
GRANT SELECT ON empresa.* TO 'lector_empresa'@'%';
GRANT SELECT ON empresa_logs.* TO 'lector_empresa'@'%';
GRANT INSERT, UPDATE, DELETE ON empresa.encuestas TO 'lector_empresa'@'%';
